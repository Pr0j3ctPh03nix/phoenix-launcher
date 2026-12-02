use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::Serialize;
use ts_rs::TS;

use crate::engine::{self, Action};
use crate::manifest::{Label, OptionKind, TreeNode};
use crate::state;

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub dest: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "WireLabel")]
    pub group: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "WireLabel")]
    pub variant: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub local_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub mtime: Option<u64>,
    pub update_available: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub yours: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub tree_group: bool,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct VariantView {
    pub id: String,
    #[ts(type = "WireLabel")]
    pub label: serde_json::Value,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct OptionView {
    pub id: String,
    pub kind: String,
    #[ts(type = "WireLabel")]
    pub label: serde_json::Value,
    #[ts(type = "WireLabel | null")]
    pub description: Option<serde_json::Value>,
    pub variants: Vec<VariantView>,
    #[ts(type = "SelectionValue")]
    pub value: serde_json::Value,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CheckView {
    pub tag: String,
    pub version: String,
    pub game_dir: String,
    pub installed: bool,
    pub changes: u32,
    pub user_changed: u32,
    pub files: Vec<FileView>,
    pub notes: Option<String>,
    pub options: Vec<OptionView>,
    pub primary_action: String,
    pub can_play: bool,
    pub can_uninstall: bool,
    pub local: bool,
    pub game_present: bool,
    #[ts(type = "number")]
    pub pending_base_bytes: u64,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InstallView {
    pub version: String,
    pub written: Vec<String>,
    pub removed: Vec<String>,
    pub up_to_date: u32,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UninstallView {
    pub version: String,
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
    pub kept: Vec<String>,
    pub vanilla_kept: bool,
    pub winmm_orig_removed: bool,
}

pub(crate) fn file_evidence(path: &Path) -> (Option<u64>, Option<u64>) {
    let Ok(md) = std::fs::metadata(path) else {
        return (None, None);
    };
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    (Some(md.len()), mtime)
}

fn label_value(l: &Label) -> serde_json::Value {
    match l {
        Label::Plain(s) => serde_json::Value::String(s.clone()),
        Label::Localized(m) => serde_json::to_value(m).unwrap_or(serde_json::Value::Null),
    }
}

fn with_foreign_pins(
    game_dir: &Path,
    keep: &crate::keep::KeepList,
    disowned: &HashSet<String>,
    mut files: Vec<FileView>,
) -> Vec<FileView> {
    let planned: HashSet<&str> = files.iter().map(|f| f.dest.as_str()).collect();
    let extra: Vec<FileView> = keep
        .files
        .keys()
        .filter(|d| !planned.contains(d.as_str()) && !disowned.contains(d.as_str()))
        .filter(|d| game_dir.join(d).exists())
        .map(|dest| {
            let (local_size, mtime) = file_evidence(&game_dir.join(dest));
            FileView {
                dest: dest.clone(),
                status: "kept".to_string(),
                group_id: None,
                group: None,
                variant: None,
                local_size,
                mtime,
                update_available: false,
                yours: true,
                tree_group: false,
            }
        })
        .collect();
    files.extend(extra);
    files
}

fn walk_tree<'a>(
    nodes: &'a [TreeNode],
    inherited: Option<(String, &'a Label)>,
    path: &str,
    out: &mut HashMap<&'a str, (String, &'a Label)>,
) {
    for (i, n) in nodes.iter().enumerate() {
        let path = format!("{path}/{i}");
        let cur = n
            .label
            .as_ref()
            .map(|l| (format!("tree:{path}"), l))
            .or_else(|| inherited.clone());
        if let Some((id, l)) = &cur {
            for d in &n.files {
                out.insert(d.as_str(), (id.clone(), l));
            }
        }
        walk_tree(&n.groups, cur, &path, out);
    }
}

pub fn build_check_view(r: engine::CheckResult) -> CheckView {
    let installed = r.installed;
    let changes = r.changes() as u32;
    let user_changed = r.files.iter().filter(|f| f.action == Action::Modified).count() as u32;
    let owner: HashMap<&str, (&str, &Label, Option<&Label>)> = r
        .options
        .iter()
        .flat_map(|o| {
            let sel = r.selections.get(&o.id).and_then(|v| v.as_str());
            let var = o.variants.iter().find(|v| Some(v.id.as_str()) == sel).map(|v| &v.label);
            let choice = o.dest.iter().map(move |d| (d.as_str(), (o.id.as_str(), &o.label, var)));
            let toggle =
                o.files.iter().map(move |f| (f.dest.as_str(), (o.id.as_str(), &o.label, None)));
            choice.chain(toggle)
        })
        .collect();
    let mut tree_owner = HashMap::new();
    walk_tree(&r.tree, None, "", &mut tree_owner);
    let files = r
        .files
        .iter()
        .map(|f| {
            let own = owner.get(f.dest.as_str());
            let tre = if own.is_none() { tree_owner.get(f.dest.as_str()) } else { None };
            let (local_size, mtime) = if f.action.is_users() {
                file_evidence(&r.game_dir.join(&f.dest))
            } else {
                (None, None)
            };
            FileView {
                dest: f.dest.clone(),
                local_size,
                mtime,
                update_available: f.update_available,
                status: match f.action {
                    Action::UpToDate => "ok",
                    Action::Update => "update",
                    Action::Install => "install",
                    Action::Remove => "remove",
                    Action::Modified if f.superseded => "kept",
                    Action::Modified => "modified",
                    Action::Kept => "kept",
                }
                .to_string(),
                group_id: own
                    .map(|(id, _, _)| id.to_string())
                    .or_else(|| tre.map(|(id, _)| id.clone())),
                group: own
                    .map(|(_, l, _)| label_value(l))
                    .or_else(|| tre.map(|(_, l)| label_value(l))),
                variant: own.and_then(|(_, _, v)| v.map(label_value)),
                yours: false,
                tree_group: tre.is_some(),
            }
        })
        .collect();
    let files = with_foreign_pins(&r.game_dir, &r.keep, &r.disowned, files);

    let options = r
        .options
        .iter()
        .map(|o| OptionView {
            id: o.id.clone(),
            kind: match o.kind {
                OptionKind::Choice => "choice",
                OptionKind::Toggle => "toggle",
            }
            .to_string(),
            label: label_value(&o.label),
            description: o.description.as_ref().map(label_value),
            variants: o
                .variants
                .iter()
                .map(|v| VariantView { id: v.id.clone(), label: label_value(&v.label) })
                .collect(),
            value: r.selections.get(&o.id).cloned().unwrap_or(serde_json::Value::Null),
        })
        .collect();

    CheckView {
        tag: r.tag,
        version: r.version,
        game_dir: r.game_dir.display().to_string(),
        installed,
        changes,
        user_changed,
        files,
        notes: r.notes,
        options,
        primary_action: if changes > 0 || !installed {
            "apply"
        } else if user_changed > 0 {
            "manage"
        } else {
            "check"
        }
        .to_string(),
        can_play: installed && changes == 0,
        can_uninstall: installed,
        local: false,
        game_present: crate::install::game_present_with_state(&r.game_dir, installed),
        pending_base_bytes: crate::install::pending_base_bytes(&r.game_dir),
    }
}

pub fn build_local_check_view(game_dir: &Path, st: &state::InstalledState) -> CheckView {
    let keep = crate::keep::KeepList::load(game_dir);
    let files: Vec<FileView> = st
        .files
        .iter()
        .map(|f| {
            let local = crate::verify::sha256_file_cached(&game_dir.join(&f.dest)).ok();
            let ok = local.as_deref() == Some(f.sha256.as_str());
            let kept = !ok && local.as_deref().is_some_and(|h| keep.is_kept(&f.dest, h, None));
            FileView {
                dest: f.dest.clone(),
                status: if ok {
                    "ok"
                } else if kept {
                    "kept"
                } else {
                    "update"
                }
                .to_string(),
                group_id: None,
                group: None,
                variant: None,
                local_size: None,
                mtime: None,
                update_available: false,
                yours: false,
                tree_group: false,
            }
        })
        .collect();
    let files = with_foreign_pins(game_dir, &keep, &HashSet::new(), files);
    let changes = files.iter().filter(|f| f.status != "ok" && f.status != "kept").count() as u32;
    CheckView {
        tag: String::new(),
        version: st.version.clone(),
        game_dir: game_dir.display().to_string(),
        installed: true,
        changes,
        user_changed: 0,
        files,
        notes: None,
        options: Vec::new(),
        primary_action: "check".to_string(),
        can_play: changes == 0,
        can_uninstall: true,
        local: true,
        game_present: true,
        pending_base_bytes: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_pins_reach_the_managed_list_exactly_once() {
        let dir = std::env::temp_dir().join("phoenix-views-foreign-pins");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut k = crate::keep::KeepList::default();
        k.pin("game/dota_phoenix/hud.vpk", "aa", None);
        k.pin("game/dota/resource/flash3/x.txt", "bb", None);
        k.pin("game/dota/retired.cfg", "dd", None);
        k.pin("game/dota/gone.txt", "cc", None);
        k.save(&dir).unwrap();
        for f in [
            "game/dota_phoenix/hud.vpk",
            "game/dota/resource/flash3/x.txt",
            "game/dota/retired.cfg",
        ] {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
        }

        let planned = vec![FileView {
            dest: "game/dota_phoenix/hud.vpk".into(),
            status: "kept".into(),
            group_id: None,
            group: None,
            variant: None,
            local_size: None,
            mtime: None,
            update_available: false,
            yours: false,
            tree_group: false,
        }];
        let disowned: HashSet<String> = ["game/dota/retired.cfg".to_string()].into_iter().collect();
        let out = with_foreign_pins(
            &dir,
            &crate::keep::KeepList::load(&dir),
            &disowned,
            planned,
        );
        assert_eq!(out.len(), 2, "the shim's own row is not duplicated");
        let mine: Vec<&FileView> = out.iter().filter(|f| f.yours).collect();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].dest, "game/dota/resource/flash3/x.txt");
        assert_eq!(mine[0].status, "kept");
        assert!(!mine[0].update_available);
        assert!(!out.iter().any(|f| f.dest == "game/dota/retired.cfg"));
        assert!(!out.iter().any(|f| f.dest == "game/dota/gone.txt"));

        let empty = std::env::temp_dir().join("phoenix-views-no-pins");
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).unwrap();
        assert!(with_foreign_pins(
            &empty,
            &crate::keep::KeepList::load(&empty),
            &HashSet::new(),
            Vec::new(),
        )
        .is_empty());

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }
}
