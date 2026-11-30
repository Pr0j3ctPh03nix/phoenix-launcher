use serde::Serialize;
use ts_rs::TS;

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct GamePlanView {
    pub version: String,
    pub files: u32,
    pub total_files: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    #[ts(type = "number")]
    pub disk_bytes: u64,
    #[ts(type = "number")]
    pub need_bytes: u64,
    #[ts(type = "number")]
    pub cached_bytes: u64,
    #[ts(type = "number | null")]
    pub free_bytes: Option<u64>,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct GameTargetView {
    pub prefix: String,
    pub path: Option<String>,
    pub name_error: Option<&'static str>,
    pub bad_base: bool,
    pub default_name: String,
    pub occupied: bool,
    pub base_occupied: bool,
    pub foreign_entries: u32,
}

pub fn subdir_issue_key(i: crate::install::SubdirIssue) -> &'static str {
    use crate::install::SubdirIssue as S;
    match i {
        S::Empty => "empty",
        S::Separator => "sep",
        S::Chars => "chars",
        S::Edge => "edge",
        S::Reserved => "reserved",
        S::TooLong => "long",
        S::NonAscii => "ascii",
    }
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct GameInstallView {
    pub game_version: String,
    pub written: u32,
    pub up_to_date: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    pub shim_version: Option<String>,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FileStateView {
    pub path: String,
    pub owner: &'static str,
    pub state: &'static str,
    #[ts(type = "number")]
    pub size: u64,
    #[ts(type = "number | null")]
    pub local_size: Option<u64>,
    #[ts(type = "number | null")]
    pub mtime: Option<u64>,
    pub wire_key: Option<String>,
    #[ts(type = "number")]
    pub wire: u64,
    pub update_available: bool,
    pub files: u32,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct GameVerifyView {
    pub version: String,
    pub total: u32,
    pub ok: u32,
    pub skipped: u32,
    pub kept: u32,
    pub files: Vec<FileStateView>,
    #[ts(type = "number")]
    pub damaged_bytes: u64,
    pub extras_truncated: bool,
    pub foreign_build: bool,
    pub phoenix_unknown: bool,
}
