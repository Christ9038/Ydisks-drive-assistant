//! Ydisks 控制台后台 API 客户端。
//!
//! - `client`：HTTP 调用与信封解析（`{ code, message, data }`）。
//! - `assets`：拉取配额 / 账号 / 渠道 / 域名。
//! - `links`：创建原始链接与短链。
//! - `short_links`：短链与渠道管理（列表、配置、调整映射、归档、删除、指标、二维码）。
//! - `reports`：统计报表（趋势 / 仪表盘 / 按链接 / 访问明细）。

pub mod assets;
pub mod client;
pub mod links;
pub mod reports;
pub mod short_links;
