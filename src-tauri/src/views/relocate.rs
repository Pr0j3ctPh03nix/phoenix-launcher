use serde::Serialize;
use ts_rs::TS;

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MoveSourceView {
    pub dir: String,
    pub present: bool,
    pub exe_inside: bool,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MoveTargetView {
    pub prefix: String,
    pub path: Option<String>,
    pub name_error: Option<&'static str>,
    pub bad_base: bool,
    pub issue: Option<&'static str>,
    pub default_name: String,
    pub base_empty: bool,
    pub same_volume: bool,
}

pub fn target_issue_key(i: crate::relocate::TargetIssue) -> &'static str {
    use crate::relocate::TargetIssue as T;
    match i {
        T::Here => "here",
        T::Inside => "inside",
        T::NotEmpty => "notEmpty",
    }
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovePlanView {
    #[ts(type = "number")]
    pub files: u64,
    #[ts(type = "number")]
    pub bytes: u64,
    pub same_volume: bool,
    #[ts(type = "number | null")]
    pub free_bytes: Option<u64>,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MoveView {
    pub dir: String,
    pub copied: bool,
    pub leftover: Option<String>,
}
