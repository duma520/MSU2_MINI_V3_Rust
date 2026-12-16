//! 渲染层：软件画布（像素/文字/图形）+ MiniMark 模板解析 + 图片加载。

pub mod canvas;
pub mod font;
pub mod gb2312;
pub mod image_load;
pub mod minimark;
pub mod pages_render;
pub mod portrait;

pub use canvas::Canvas;
