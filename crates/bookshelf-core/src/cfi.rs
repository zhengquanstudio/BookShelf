//! CFI（EPUB Canonical Fragment Identifier）解析与生成。
//!
//! 为什么要有这个模块：阅读位置必须能存下来、换端还能回到同一处。老客户端把位置存进
//! `reading_state.locator_json`，里面就是 CFI 字符串（23 条历史记录全是 CFI）；Web 前端
//! （foliate-js）也认 CFI。所以 Rust 端必须**能读回老数据**、并能生成前端认得的字符串。
//!
//! 支持的三类形态（全部来自真实数据，不是照规范抄的教科书例子）：
//!
//! ```text
//! epubcfi(/6/4[chap01ref]!/4[body01]/10[para05]/1:3[yyy])   // 单点
//! epubcfi(/6/30!/4,/12/1:88,/16/1:59)                       // parent + start + end
//! epubcfi(/6/2!/4/2,,/2)                                    // start 为空（双逗号）
//! ```
//!
//! 关键设计：**区间是三段式** `parent,start,end`，`start`/`end` 只是挂在 parent 最后一段上
//! 的尾巴，任意一段都可以为空。把它硬压成"两条完整路径"就会丢掉 parent，往返对不上——
//! 老数据里 `epubcfi(/6/2!/4/2,,/2)` 正是这种写法。
//!
//! 生成侧有一条硬规则：**字符偏移（`:n`）只能落在奇数步**。foliate-js 序列化时只对
//! `index % 2 == 1` 的步骤输出 offset，写在偶数元素步上会被静默吞掉，位置退化成整段开头。
//! `validate()` 会把这个错误抓出来。

use anyhow::{anyhow, bail, Result};
use std::fmt;

/// 一个完整 CFI：单点或区间。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cfi {
    Path(CfiPath),
    Range(CfiRange),
}

/// 区间：`parent,start,end`。parent 为空表示整条都空（罕用但可解析）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfiRange {
    pub parent: CfiPath,
    /// 挂在 parent 最后一段上的起始尾巴（可为空）
    pub start: Vec<Step>,
    /// 结束尾巴（可为空）
    pub end: Vec<Step>,
}

/// 一条路径：若干段，段之间用 `!` 分隔（第二段起表示"进入内容文档内部"）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CfiPath {
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Segment {
    /// 该段是否由 `!` 引入（跨文档）
    pub indirection: bool,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// 步骤数值（元素子节点下标，或文字块下标）
    pub index: usize,
    /// 字符偏移（`1:3` 里的 3）
    pub offset: Option<usize>,
    /// `[id]` 断言
    pub assertion: Option<String>,
    /// 本模块不解析的尾巴（`~`、`@` 等），原样保留
    pub raw_extra: Option<String>,
}

impl Cfi {
    pub fn parse(input: &str) -> Result<Cfi> {
        let trimmed = input.trim();
        let body = if let Some(rest) = trimmed.strip_prefix("epubcfi(") {
            rest.strip_suffix(')')
                .ok_or_else(|| anyhow!("CFI 缺少右括号: {input}"))?
        } else if trimmed.starts_with('/') || trimmed.starts_with(',') {
            trimmed
        } else {
            bail!("不是 CFI: {input}");
        };

        let chunks = split_top_level_commas(body)?;
        match chunks.len() {
            1 => Ok(Cfi::Path(parse_path(chunks[0])?)),
            2 => bail!("CFI 区间只有两段（parent,start,end 应为三段）: {input}"),
            3 => {
                let parent = if chunks[0].trim().is_empty() {
                    CfiPath::default()
                } else {
                    parse_path(chunks[0])?
                };
                Ok(Cfi::Range(CfiRange {
                    parent,
                    start: parse_steps(chunks[1])?,
                    end: parse_steps(chunks[2])?,
                }))
            }
            n => bail!("CFI 里逗号过多（{n} 段）: {input}"),
        }
    }

    /// CFI 的字符串形式就是 `epubcfi(...)`，解析/定位/存储都直接调 `.to_string()`。
    /// 不实现 Display 是为了避免与 Debug 混用时的歧义，这里显式 allow。
    #[allow(clippy::inherent_to_string)]
    pub fn to_string(&self) -> String {
        format!("epubcfi({})", self.body())
    }

    fn body(&self) -> String {
        match self {
            Cfi::Path(p) => p.body(),
            Cfi::Range(r) => format!(
                "{},{},{}",
                r.parent.body(),
                steps_body(&r.start),
                steps_body(&r.end)
            ),
        }
    }

    /// 父路径（单点就是自身；区间是共享前缀）
    pub fn start_path(&self) -> &CfiPath {
        match self {
            Cfi::Path(p) => p,
            Cfi::Range(r) => &r.parent,
        }
    }

    pub fn is_range(&self) -> bool {
        matches!(self, Cfi::Range(_))
    }

    /// 定位到的字符偏移：优先区间起点，其次父路径最后一步。
    pub fn char_offset(&self) -> Option<usize> {
        match self {
            Cfi::Path(p) => p.last_offset(),
            Cfi::Range(r) => r
                .start
                .iter()
                .rev()
                .find_map(|s| s.offset)
                .or_else(|| r.parent.last_offset()),
        }
    }

    /// 元素路径（丢掉字符偏移与断言之外的位置信息），用于"同一段落不同字符位置"的粗比较。
    pub fn element_path(&self) -> String {
        let mut out = String::new();
        for (i, seg) in self.start_path().segments.iter().enumerate() {
            if seg.indirection && i > 0 {
                out.push('!');
            }
            for step in &seg.steps {
                // 文字步（带字符偏移）不属于元素路径
                if step.offset.is_some() {
                    continue;
                }
                out.push('/');
                out.push_str(&step.index.to_string());
                if let Some(id) = &step.assertion {
                    out.push('[');
                    out.push_str(id);
                    out.push(']');
                }
            }
        }
        out
    }
}

impl CfiPath {
    fn body(&self) -> String {
        let mut out = String::new();
        for (i, seg) in self.segments.iter().enumerate() {
            if seg.indirection && i > 0 {
                out.push('!');
            }
            out.push_str(&steps_body(&seg.steps));
        }
        out
    }

    fn last_offset(&self) -> Option<usize> {
        self.segments
            .iter()
            .rev()
            .flat_map(|s| s.steps.iter().rev())
            .find_map(|s| s.offset)
    }
}

impl fmt::Display for CfiPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.body())
    }
}

fn step_body(step: &Step) -> String {
    let mut s = format!("/{}", step.index);
    if let Some(off) = step.offset {
        s.push(':');
        s.push_str(&off.to_string());
    }
    if let Some(id) = &step.assertion {
        s.push('[');
        s.push_str(&id.replace('^', "^^").replace('[', "^[").replace(']', "^]"));
        s.push(']');
    }
    if let Some(extra) = &step.raw_extra {
        s.push_str(extra);
    }
    s
}

fn steps_body(steps: &[Step]) -> String {
    steps.iter().map(step_body).collect()
}

/// 按顶层逗号切分，方括号内的逗号不算（断言里可能有 `,`）。
fn split_top_level_commas(body: &str) -> Result<Vec<&str>> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut escaped = false;
    for (i, c) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '^' => escaped = true,
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        bail!("CFI 里方括号不配对");
    }
    parts.push(&body[start..]);
    Ok(parts)
}

fn parse_path(body: &str) -> Result<CfiPath> {
    if body.trim().is_empty() {
        bail!("CFI 路径为空");
    }
    let mut segments = Vec::new();
    let mut cur = Segment::default();
    let mut buf = String::new();
    let mut depth = 0usize;
    let mut escaped = false;

    for c in body.chars() {
        if escaped {
            buf.push('^');
            buf.push(c);
            escaped = false;
            continue;
        }
        match c {
            '^' => escaped = true,
            '[' => {
                depth += 1;
                buf.push(c);
            }
            ']' => {
                depth = depth.saturating_sub(1);
                buf.push(c);
            }
            '!' if depth == 0 => {
                if buf.trim().is_empty() {
                    bail!("CFI 里出现空段（连续的 !）");
                }
                cur.steps = parse_steps(&buf)?;
                segments.push(cur);
                buf.clear();
                cur = Segment {
                    indirection: true,
                    steps: Vec::new(),
                };
            }
            _ => buf.push(c),
        }
    }
    if escaped {
        buf.push('^');
    }
    if depth != 0 {
        bail!("CFI 里方括号不配对");
    }
    if !buf.trim().is_empty() {
        cur.steps = parse_steps(&buf)?;
        segments.push(cur);
    } else if segments.is_empty() {
        bail!("CFI 里没有有效步骤");
    }
    Ok(CfiPath { segments })
}

/// 解析一段步骤串，例如 `/12/1:88`。
fn parse_steps(text: &str) -> Result<Vec<Step>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if !trimmed.starts_with('/') {
        bail!("CFI 步骤必须以 / 开头: {trimmed}");
    }
    let mut rest = trimmed;
    let mut steps = Vec::new();
    while !rest.is_empty() {
        rest = rest
            .strip_prefix('/')
            .ok_or_else(|| anyhow!("步骤解析错位: {rest}"))?;
        let mut digits = String::new();
        while let Some(c) = rest.chars().next() {
            if c.is_ascii_digit() {
                digits.push(c);
                rest = &rest[c.len_utf8()..];
            } else {
                break;
            }
        }
        if digits.is_empty() {
            bail!("步骤缺少数值: {trimmed}");
        }
        let index: usize = digits.parse()?;

        let mut offset: Option<usize> = None;
        let mut assertion: Option<String> = None;
        let mut raw_extra: Option<String> = None;

        if let Some(stripped) = rest.strip_prefix(':') {
            let mut num = String::new();
            let mut consumed = 0usize;
            for c in stripped.chars() {
                if c.is_ascii_digit() {
                    num.push(c);
                    consumed += c.len_utf8();
                } else {
                    break;
                }
            }
            if num.is_empty() {
                bail!("字符偏移缺少数值: {trimmed}");
            }
            offset = Some(num.parse()?);
            rest = &stripped[consumed..];
        }

        if let Some(stripped) = rest.strip_prefix('[') {
            let mut escaped = false;
            let mut end = None;
            for (i, c) in stripped.char_indices() {
                if escaped {
                    escaped = false;
                    continue;
                }
                match c {
                    '^' => escaped = true,
                    ']' => {
                        end = Some(i);
                        break;
                    }
                    _ => {}
                }
            }
            let end = end.ok_or_else(|| anyhow!("断言缺少右方括号: {trimmed}"))?;
            assertion = Some(unescape_cfi(&stripped[..end]));
            rest = &stripped[end + 1..];
        }

        if !rest.is_empty() && !rest.starts_with('/') {
            let cut = rest.find('/').unwrap_or(rest.len());
            raw_extra = Some(rest[..cut].to_string());
            rest = &rest[cut..];
        }

        steps.push(Step {
            index,
            offset,
            assertion,
            raw_extra,
        });
    }
    Ok(steps)
}

fn unescape_cfi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut escaped = false;
    for c in s.chars() {
        if escaped {
            out.push(c);
            escaped = false;
            continue;
        }
        if c == '^' {
            escaped = true;
            continue;
        }
        out.push(c);
    }
    if escaped {
        out.push('^');
    }
    out
}

/// spine 位置（0 基）→ CFI 第一段该写的偶数步骤值。
/// EPUB 规定元素子节点编号从 2 起、步长 2，spine 的第一个 itemref 是 `/6/2`。
pub fn spine_step(spine_index: usize) -> usize {
    2 * (spine_index + 1)
}

/// 生成「某本书第 N 章开头」的 CFI。`idref` 可选，会带断言。
pub fn chapter_cfi(spine_index: usize, idref: Option<&str>) -> String {
    let mut s = format!("/6/{}", spine_step(spine_index));
    if let Some(id) = idref {
        s.push('[');
        s.push_str(id);
        s.push(']');
    }
    format!("epubcfi({})", s)
}

/// 生成「某章内某个元素」的 CFI（不带字符偏移）。
/// `element_steps` 是从内容文档根往下的**元素**子节点下标（偶数，例如 `[4, 10, 2]`）。
pub fn element_cfi(spine_index: usize, element_steps: &[usize]) -> String {
    let mut s = format!("/6/{}!/4", spine_step(spine_index));
    for st in element_steps {
        s.push('/');
        s.push_str(&st.to_string());
    }
    format!("epubcfi({})", s)
}

/// 生成「某章内某个元素里的第 offset 个字符」的 CFI。
///
/// 末尾固定追加 `/1:{offset}`：字符偏移必须落在**奇数文字步**上，否则 foliate-js
/// 序列化时会把它丢掉（`partToString` 只对 `index % 2 === 1` 输出 offset）。
/// `1` 表示"第一个元素子节点之后的那块文字"，纯文字段落（`<p>text</p>`）正是这一块。
pub fn point_cfi(spine_index: usize, element_steps: &[usize], offset: usize) -> String {
    let mut s = format!("/6/{}!/4", spine_step(spine_index));
    for st in element_steps {
        s.push('/');
        s.push_str(&st.to_string());
    }
    format!("epubcfi({}/1:{})", s, offset)
}

/// 从 CFI 里读回章节序号（0 基）。区间只看 parent。
pub fn spine_index_of(cfi: &Cfi) -> Option<usize> {
    let first = cfi.start_path().segments.first()?;
    let spine_step_value = first.steps.get(1)?;
    if spine_step_value.index < 2 || spine_step_value.index % 2 != 0 {
        return None;
    }
    Some(spine_step_value.index / 2 - 1)
}

/// 结构性校验：返回违反 CFI 规则的地方（空表示没问题）。
/// 目前抓两条最容易犯的错：字符偏移写在偶数元素步上、`!` 出现在第一段。
pub fn validate(cfi: &Cfi) -> Vec<String> {
    let mut issues = Vec::new();
    for (si, seg) in cfi.start_path().segments.iter().enumerate() {
        if si == 0 && seg.indirection {
            issues.push("第一段不应带 !（跨文档段只能从第二段起）".to_string());
        }
        check_offsets(&seg.steps, "路径", &mut issues);
    }
    if let Cfi::Range(r) = cfi {
        check_offsets(&r.start, "区间 start ", &mut issues);
        check_offsets(&r.end, "区间 end ", &mut issues);
    }
    issues
}

fn check_offsets(steps: &[Step], where_: &str, issues: &mut Vec<String>) {
    for step in steps {
        if step.offset.is_some() && step.index % 2 == 0 {
            issues.push(format!(
                "{where_}的字符偏移写在元素步 /{} 上，规范要求落在奇数文字步",
                step.index
            ));
        }
    }
}

/// 0.2.11：阅读位置 / 书签里存的 CFI 是否可用（单点、结构合法、长度合理）。
/// 桌面端 `save_position` / `open_book` / `add_bookmark` 都先过这一关，非法当 `None`，
/// 前端拿不到 CFI 就走「章节 + 比例」降级，不会白屏。
pub fn is_valid_locator(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() || t.len() > 512 || !t.starts_with("epubcfi(") {
        return false;
    }
    match Cfi::parse(t) {
        Ok(c) => !c.is_range() && validate(&c).is_empty(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 老库 `reading_state.locator_json` 里真实出现过的 CFI。
    /// 不是编的例子，是迁移时**必须读回**的数据。
    const REAL_WORLD: &[&str] = &[
        "epubcfi(/6/30!/4,/12/1:88,/16/1:59)",
        "epubcfi(/6/2!/4/2,,/2)",
        "epubcfi(/6/4!/4/2,,/2)",
        "epubcfi(/6/6!/4,/6/1:129,/8/1:76)",
        "epubcfi(/6/6!/4/2,/2,/12/6/2/2/1:10)",
        "epubcfi(/6/28!/4,/2,/6/1:52)",
        "epubcfi(/6/6!/4/2,/2,/4/6/2/4/4/2/1:9)",
        "epubcfi(/6/6!/4/44,/1:141,/1:356)",
        "epubcfi(/6/4!/4,/2,/18/1:137)",
        "epubcfi(/6/4!/4,/52/1:50,/58/1:50)",
        "epubcfi(/6/4!/4,/2,/6/2/1:14)",
        "epubcfi(/6/4!/4,/48,/56/1:106)",
        "epubcfi(/6/4!/4/2/10,/10,/26/2/2/1:6)",
        "epubcfi(/6/18!/4/2[chapter],/12,/16/1:34)",
        "epubcfi(/6/12!/4/10,/1:0,/1:193)",
        "epubcfi(/6/24!/4/2,/48/1:75,/50/1:76)",
        "epubcfi(/6/6!/4,/32,/36/1:52)",
        "epubcfi(/6/4[chap01ref]!/4[body01]/10[para05]/1:3[yyy])",
    ];

    #[test]
    fn round_trips_all_real_world_cfis() {
        for s in REAL_WORLD {
            let parsed = Cfi::parse(s).unwrap_or_else(|e| panic!("解析失败 {s}: {e}"));
            assert_eq!(parsed.to_string(), *s, "回写应逐字节一致: {s}");
        }
    }

    #[test]
    fn reads_spine_index_from_real_world() {
        assert_eq!(
            spine_index_of(&Cfi::parse("epubcfi(/6/30!/4,/12/1:88,/16/1:59)").unwrap()),
            Some(14)
        );
        assert_eq!(
            spine_index_of(&Cfi::parse("epubcfi(/6/2!/4/2,,/2)").unwrap()),
            Some(0)
        );
        assert_eq!(
            spine_index_of(
                &Cfi::parse("epubcfi(/6/4[chap01ref]!/4[body01]/10[para05]/1:3[yyy])").unwrap()
            ),
            Some(1)
        );
    }

    #[test]
    fn handles_empty_range_start() {
        let cfi = Cfi::parse("epubcfi(/6/2!/4/2,,/2)").unwrap();
        match &cfi {
            Cfi::Range(r) => {
                assert!(r.start.is_empty());
                assert_eq!(r.end.len(), 1);
                assert_eq!(r.end[0].index, 2);
            }
            _ => panic!("应识别为区间"),
        }
        assert!(cfi.is_range());
        assert_eq!(cfi.char_offset(), None);
    }

    #[test]
    fn range_offsets_and_assertions() {
        let cfi = Cfi::parse("epubcfi(/6/18!/4/2[chapter],/12,/16/1:34)").unwrap();
        // 起点挂在 parent + "/12" 上，本身不带偏移；34 是区间终点
        assert_eq!(cfi.char_offset(), None);
        match &cfi {
            Cfi::Range(r) => assert_eq!(r.end.last().and_then(|s| s.offset), Some(34)),
            _ => panic!("应为区间"),
        }
        assert_eq!(cfi.element_path(), "/6/18!/4/2[chapter]");
        assert_eq!(spine_index_of(&cfi), Some(8));
    }

    #[test]
    fn parses_plain_and_no_wrapper() {
        let a = Cfi::parse("epubcfi(/6/2!/4/2/1:0)").unwrap();
        let b = Cfi::parse("/6/2!/4/2/1:0").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.to_string(), "epubcfi(/6/2!/4/2/1:0)");
    }

    #[test]
    fn generates_spine_and_element_paths() {
        assert_eq!(chapter_cfi(0, None), "epubcfi(/6/2)");
        assert_eq!(
            chapter_cfi(1, Some("chap01ref")),
            "epubcfi(/6/4[chap01ref])"
        );
        assert_eq!(element_cfi(2, &[2, 10, 2]), "epubcfi(/6/6!/4/2/10/2)");
        // 字符偏移必须落在奇数文字步
        assert_eq!(point_cfi(2, &[2, 10, 2], 7), "epubcfi(/6/6!/4/2/10/2/1:7)");
        assert!(validate(&Cfi::parse(&point_cfi(2, &[2], 7)).unwrap()).is_empty());
        // 自产自解
        let cfi = Cfi::parse(&point_cfi(5, &[2, 4], 12)).unwrap();
        assert_eq!(spine_index_of(&cfi), Some(5));
        assert_eq!(cfi.char_offset(), Some(12));
    }

    #[test]
    fn element_path_drops_char_offsets() {
        let cfi = Cfi::parse("epubcfi(/6/4!/4/10/1:3)").unwrap();
        assert_eq!(cfi.element_path(), "/6/4!/4/10");
    }

    #[test]
    fn flags_offset_on_element_step() {
        let bad = Cfi::parse("epubcfi(/6/6!/4/2/10/2:7)").unwrap();
        let issues = validate(&bad);
        assert_eq!(issues.len(), 1);
        assert!(issues[0].contains("元素步"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(Cfi::parse("epubcfi(/6/4").is_err());
        assert!(Cfi::parse("nonsense").is_err());
        assert!(Cfi::parse("epubcfi(/6/4[abc)").is_err());
        assert!(Cfi::parse("epubcfi(/6/4!!/4)").is_err());
        assert!(Cfi::parse("epubcfi(/6/x)").is_err());
        // 两段式区间不合法
        assert!(Cfi::parse("epubcfi(/6/4,/2)").is_err());
    }

    #[test]
    fn keeps_unknown_decorations() {
        let s = "epubcfi(/6/4!/4/2~3.14)";
        let cfi = Cfi::parse(s).unwrap();
        assert_eq!(cfi.to_string(), s);
    }

    #[test]
    fn locator_validator_accepts_points_rejects_rest() {
        assert!(is_valid_locator("epubcfi(/6/4!/4/2/10/2/1:7)"));
        assert!(is_valid_locator(&point_cfi(3, &[2, 4], 12)));
        // 区间不是定位点；残缺 / 胡写 / 超长都不要
        assert!(!is_valid_locator("epubcfi(/6/2!/4/2,,/2)"));
        assert!(!is_valid_locator("epubcfi(/6/4"));
        assert!(!is_valid_locator("nonsense"));
        assert!(!is_valid_locator(""));
        assert!(!is_valid_locator(&format!(
            "epubcfi(/6/4!/4/2{}[{}])",
            "/2".repeat(260),
            "x".repeat(10)
        )));
    }
}
