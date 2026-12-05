//! 一个够用就好的 XML → 节点树。FB2 是原生 XML，DOCX 的 `document.xml` 也是，
//! 两边都需要「按名字取子节点、取属性、取纯文本」这几件事，就放在一处。
//!
//! 不做命名空间校验、不做 DTD、不保留注释；名字统一取冒号后半段并转小写
//! （`w:p` → `p`，`l:href` → `href`），够解析电子书这类文档。

use anyhow::Result;
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::textdoc;

#[derive(Debug, Default, Clone)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub kids: Vec<Kid>,
}

#[derive(Debug, Clone)]
pub enum Kid {
    Node(Box<Node>),
    Text(String),
}

pub fn local(name: &[u8]) -> String {
    let full = String::from_utf8_lossy(name);
    full.rsplit(':')
        .next()
        .unwrap_or(&full)
        .to_ascii_lowercase()
}

impl Node {
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn attr_any(&self, keys: &[&str]) -> Option<&str> {
        keys.iter().find_map(|k| self.attr(k))
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find_map(|k| match k {
            Kid::Node(n) if n.name == name => Some(n.as_ref()),
            _ => None,
        })
    }

    /// 按路径一路找下去：`node.path(&["ppr", "pstyle"])`
    pub fn path(&self, names: &[&str]) -> Option<&Node> {
        let mut cur = self;
        for n in names {
            cur = cur.child(n)?;
        }
        Some(cur)
    }

    pub fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.kids.iter().filter_map(move |k| match k {
            Kid::Node(n) if n.name == name => Some(n.as_ref()),
            _ => None,
        })
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.kids.iter().filter_map(|k| match k {
            Kid::Node(n) => Some(n.as_ref()),
            _ => None,
        })
    }

    /// 全部纯文本，连续空白压成一个空格。
    pub fn text(&self) -> String {
        let mut s = String::new();
        self.walk_text(&mut s);
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    pub fn walk_text(&self, out: &mut String) {
        for k in &self.kids {
            match k {
                Kid::Text(t) => out.push_str(t),
                Kid::Node(n) => n.walk_text(out),
            }
        }
    }
}

fn node_of(e: &quick_xml::events::BytesStart<'_>) -> Node {
    Node {
        name: local(e.name().as_ref()),
        attrs: e
            .attributes()
            .flatten()
            .map(|a| {
                let v = a
                    .unescape_value()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|_| String::from_utf8_lossy(&a.value).to_string());
                (local(a.key.as_ref()), v)
            })
            .collect(),
        kids: Vec::new(),
    }
}

fn close(stack: &mut Vec<Node>, root: &mut Node) {
    if let Some(node) = stack.pop() {
        match stack.last_mut() {
            Some(parent) => parent.kids.push(Kid::Node(Box::new(node))),
            None => root.kids.push(Kid::Node(Box::new(node))),
        }
    }
}

/// 解析成树。根节点叫 `#root`，真正的文档元素是它的第一个子节点。
pub fn parse(bytes: &[u8]) -> Result<Node> {
    let (text, _enc, _lossy) = textdoc::decode_bytes(bytes);
    let mut reader = Reader::from_str(&text);
    reader.config_mut().trim_text(false);

    let mut root = Node {
        name: "#root".into(),
        ..Default::default()
    };
    let mut stack: Vec<Node> = Vec::new();
    let mut seen = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                stack.push(node_of(&e));
                seen = true;
            }
            Ok(Event::Empty(e)) => {
                stack.push(node_of(&e));
                close(&mut stack, &mut root);
                seen = true;
            }
            Ok(Event::End(_)) => close(&mut stack, &mut root),
            Ok(Event::Text(t)) => {
                if let Some(parent) = stack.last_mut() {
                    let s = t.unescape().map(|c| c.to_string()).unwrap_or_default();
                    if !s.trim().is_empty() {
                        parent.kids.push(Kid::Text(s));
                    }
                }
            }
            Ok(Event::CData(t)) => {
                if let Some(parent) = stack.last_mut() {
                    let s = String::from_utf8_lossy(&t).to_string();
                    if !s.trim().is_empty() {
                        parent.kids.push(Kid::Text(s));
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(anyhow::anyhow!(
                    "XML 解析在第 {} 字节出错: {e}",
                    reader.buffer_position()
                ))
            }
            _ => {}
        }
    }
    if !seen {
        return Err(anyhow::anyhow!("这个文件里没有 XML 内容"));
    }
    Ok(root)
}

/// 文档元素（`<FictionBook>`、`<w:document>` 那一层）。
pub fn document(root: &Node) -> Option<&Node> {
    root.nodes().next()
}

pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_and_prefixed_names() {
        let root = parse(
            r#"<w:document xmlns:w="x"><w:body><w:p w:val="a"><w:r><w:t>你好</w:t></w:r></w:p></w:body></w:document>"#
                .as_bytes(),
        )
        .unwrap();
        let doc = document(&root).unwrap();
        assert_eq!(doc.name, "document");
        let body = doc.child("body").unwrap();
        let p = body.child("p").unwrap();
        assert_eq!(p.attr("val"), Some("a"));
        assert_eq!(p.text(), "你好");
        assert_eq!(
            p.path(&["r", "t"]).map(|n| n.text()).unwrap_or_default(),
            "你好"
        );
    }

    #[test]
    fn unescapes_attribute_values() {
        let root = parse(br#"<a href="x?a=1&amp;b=2"/>"#).unwrap();
        let a = document(&root).unwrap();
        assert_eq!(a.attr("href"), Some("x?a=1&b=2"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(b"not xml").is_err());
    }
}
