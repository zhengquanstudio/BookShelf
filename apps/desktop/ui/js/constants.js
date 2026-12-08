// 书格 BookShelf · 前端常量（0.1.69 工程线从 app.js 拆出）
//
// 只放「定义后不再改」的字面量。会变的全局状态（FORMAT_SPECS / filterState /
// baseBooks 等）留在 app.js，否则模块化会让赋值语义变味。

// 主目录由 Rust 的 library_roots 给出；全新安装保持空值并显示首次启动引导。
export const DEFAULT_ROOT = "";

export const UI_THEMES = ["paper", "sand", "gray", "eye", "night", "black"];
export const UI_ACCENTS = ["bronze", "blue", "green", "purple", "amber", "rose"];

export const CV_DEFAULT = { fit: "cover", spine: "off", shadow: "on" };

export const FILTER_LABEL = { author: "作者", series: "系列", folder: "文件夹", tag: "标签" };

export const VIEW_LABEL = { favorite: "收藏", pending: "待整理", archived: "已归档", failed: "识别失败" };

// 0.1.76：排序扩到 10 项（基础 6 + 阅读 4）
export const SORT_LABEL = {
  recent: "最近更新", title: "书名", author: "作者", size: "大小",
  format: "格式", added: "添加日期", progress: "阅读进度",
  lastread: "最近阅读", favorite: "收藏", confidence: "识别置信度",
};

export const STATE_OPTIONS = [
  { value: "unread", label: "未读" },
  { value: "reading", label: "在读" },
  { value: "finished", label: "已读完" },
];
export const COVER_OPTIONS = [
  { value: "yes", label: "有封面" },
  { value: "no", label: "无封面" },
];

