//! Read a deliberately small subset of either the original preferences or
//! a Rust workspace export. No repository is opened during parsing or preview.
//! Unknown fields (including commands, secrets and Git paths) are ignored.
use crate::catalog::{Catalog, Item, Workspace};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};
const FORMAT: &str = "RevGrove.Workspaces";
const LIMIT: u64 = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 25_000;
const MAX_SPACES: usize = 256;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Node {
    id: PathBuf,
    name: String,
    is_repository: bool,
    bookmark: i32,
    sub_nodes: Vec<Node>,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct OriginalSpace {
    name: String,
    color: Option<u32>,
    default_clone_dir: Option<PathBuf>,
    restore_on_startup: Option<bool>,
    active_idx: i32,
    repositories: Vec<PathBuf>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Document {
    format: Option<String>,
    version: Option<u32>,
    spaces: Vec<Workspace>,
    #[serde(rename = "RepositoryNodes")]
    nodes: Option<Vec<Node>>,
    #[serde(rename = "Workspaces")]
    original: Option<Vec<OriginalSpace>>,
}
#[derive(Serialize)]
struct Archive<'a> {
    format: &'static str,
    version: u32,
    spaces: &'a [Workspace],
}
pub struct Preview {
    pub spaces: Vec<Workspace>,
    pub original: bool,
    pub skipped: usize,
    pub networks: usize,
}
fn normalized_name(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect()
}
fn imported_group(raw: &str) -> String {
    raw.split(" / ")
        .take(32)
        .map(normalized_name)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
}
fn key(path: &Path) -> String {
    let value = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        value.to_lowercase()
    } else {
        value
    }
}
fn checked(path: PathBuf) -> Option<PathBuf> {
    if !path.is_absolute()
        || path.components().any(|c| c == Component::ParentDir)
        || path.to_str()?.chars().any(char::is_control)
    {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::UNC(_,_)))
        {
            return None;
        }
        if path.components().any(|c|matches!(c,Component::Normal(part) if part.to_string_lossy().contains([':', '*','?','"','<','>','|']))){return None}
    }
    Some(path.components().collect())
}
fn unique(raw: &str, existing: &mut HashSet<String>) -> String {
    let mut label = normalized_name(raw);
    if label.is_empty() {
        label = "导入的工作空间".into()
    }
    if existing.insert(label.to_lowercase()) {
        return label;
    }
    for n in 2.. {
        let suffix = format!(" ({n})");
        let cut: String = label.chars().take(64 - suffix.len()).collect();
        let candidate = format!("{cut}{suffix}");
        if existing.insert(candidate.to_lowercase()) {
            return candidate;
        }
    }
    unreachable!()
}

fn traverse(
    nodes: Vec<Node>,
    trail: &str,
    out: &mut Workspace,
    depth: usize,
) -> Result<(), String> {
    if depth > 32 {
        return Err("原版目录分组层级过深".into());
    }
    for node in nodes {
        let name = normalized_name(&node.name);
        if node.is_repository {
            if out.repos.len() >= MAX_ENTRIES {
                return Err("仓库项过多，请先分批导出".into());
            }
            let mut item = Item::restored(node.id);
            if item.title() != name {
                item.alias = name;
            }
            item.group = trail.to_owned();
            item.pinned = node.bookmark > 0;
            item.bookmark = u8::try_from(node.bookmark)
                .ok()
                .filter(|v| *v <= 7)
                .unwrap_or(0);
            out.repos.push(item);
        } else {
            let group = if trail.is_empty() {
                name
            } else if name.is_empty() {
                trail.to_owned()
            } else {
                imported_group(&format!("{trail} / {name}"))
            };
            if !group.is_empty() {
                out.groups.push(group.clone())
            }
            traverse(node.sub_nodes, &group, out, depth + 1)?
        }
    }
    Ok(())
}
impl Preview {
    fn parse(bytes: &[u8], book: &Catalog) -> Result<Self, String> {
        if bytes.len() as u64 > LIMIT {
            return Err("工作空间文件超过 8 MiB 上限".into());
        }
        let doc: Document =
            serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
                .map_err(|e| {
                    format!(
                        "工作空间 JSON 格式不符，位于第 {} 行、第 {} 列",
                        e.line(),
                        e.column()
                    )
                })?;
        let mut output = Self {
            spaces: Vec::new(),
            original: doc.format.is_none(),
            skipped: 0,
            networks: 0,
        };
        if let Some(name) = doc.format {
            if (name != FORMAT && name != "SourceGitRust.Workspaces") || doc.version != Some(1) {
                return Err("无法识别工作空间格式或版本".into());
            }
            output.spaces = doc.spaces;
        } else if doc.nodes.is_some() || doc.original.is_some() {
            let mut all = Workspace {
                name: "原版仓库".into(),
                ..Default::default()
            };
            traverse(doc.nodes.unwrap_or_default(), "", &mut all, 0)?;
            let mut by_path = HashMap::new();
            for item in &all.repos {
                by_path
                    .entry(key(&item.path))
                    .or_insert_with(|| item.clone());
            }
            let mut size = all.repos.len();
            if !all.repos.is_empty() {
                output.spaces.push(all)
            }
            for original in doc.original.unwrap_or_default() {
                size += original.repositories.len();
                if size > MAX_ENTRIES {
                    return Err("超过导入仓库总数上限".into());
                }
                let repos = original
                    .repositories
                    .iter()
                    .map(|path| {
                        by_path
                            .get(&key(path))
                            .cloned()
                            .unwrap_or_else(|| Item::restored(path.clone()))
                    })
                    .collect();
                output.spaces.push(Workspace {
                    name: original.name,
                    color: original.color.map(|n| n & 0xffffff),
                    clone_dir: original.default_clone_dir,
                    start_empty: original.restore_on_startup == Some(false),
                    repos,
                    tabs: original.repositories,
                    selected: original.active_idx.max(0) as usize,
                    ..Default::default()
                });
            }
        } else {
            return Err("请选择 SourceGit 的 preference.json 或本应用导出的工作空间文件".into());
        }
        if output.spaces.len() > MAX_SPACES
            || output
                .spaces
                .iter()
                .map(|s| s.repos.len().max(s.tabs.len()))
                .sum::<usize>()
                > MAX_ENTRIES
        {
            return Err("一次最多导入 256 个工作空间，共 25,000 个仓库项".into());
        }
        let mut names: HashSet<_> = book.spaces.iter().map(|s| s.name.to_lowercase()).collect();
        for space in &mut output.spaces {
            space.color = space.color.map(|n| n & 0xffffff);
            space.clone_dir = space.clone_dir.take().and_then(|d| {
                let raw = d.to_str()?;
                match crate::catalog::profile::folder(raw) {
                    Ok(value) => {
                        if value.as_deref().is_some_and(|v| key(v).starts_with("//")) {
                            output.networks += 1;
                        }
                        value
                    }
                    Err(_) => {
                        output.skipped += 1;
                        None
                    }
                }
            });
            space.name = unique(&space.name, &mut names);
            let mut paths = HashMap::new();
            let mut groups = HashSet::new();
            space.groups = std::mem::take(&mut space.groups)
                .into_iter()
                .map(|g| imported_group(&g))
                .filter(|n| !n.is_empty() && groups.insert(n.clone()))
                .collect();
            for mut item in std::mem::take(&mut space.repos) {
                let Some(path) = checked(item.path) else {
                    output.skipped += 1;
                    continue;
                };
                let k = key(&path);
                if paths.contains_key(&k) {
                    output.skipped += 1;
                    continue;
                }
                if k.starts_with("//") {
                    output.networks += 1
                }
                paths.insert(k, path.clone());
                item.path = path;
                item.alias = normalized_name(&item.alias);
                item.group = imported_group(&item.group);
                if item.bookmark > 7 {
                    item.bookmark = 0
                }
                if !item.group.is_empty() && groups.insert(item.group.clone()) {
                    space.groups.push(item.group.clone())
                }
                space.repos.push(item);
            }
            let selected = space.tabs.get(space.selected).map(|p| key(p));
            let mut seen = HashSet::new();
            space.tabs = space
                .tabs
                .iter()
                .filter_map(|path| {
                    let valid = checked(path.clone())?;
                    let k = key(&valid);
                    if !seen.insert(k.clone()) {
                        return None;
                    }
                    paths.get(&k).cloned()
                })
                .collect();
            space.selected = selected
                .and_then(|k| space.tabs.iter().position(|p| key(p) == k))
                .unwrap_or_default();
            let fixed: HashSet<_> = space.fixed.iter().map(|p| key(p)).collect();
            space.fixed = space
                .tabs
                .iter()
                .filter(|p| fixed.contains(&key(p)))
                .cloned()
                .collect();
            space.repair_groups();
        }
        if output.spaces.is_empty()
            || output
                .spaces
                .iter()
                .all(|s| s.repos.is_empty() && s.groups.is_empty())
        {
            return Err("所选文件中没有可导入的仓库或分组".into());
        }
        Ok(output)
    }

    pub fn read(path: &Path, book: &Catalog) -> Result<Self, String> {
        let info = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !info.is_file() || info.len() > LIMIT {
            return Err("请选择不超过 8 MiB 的普通 JSON 文件".into());
        }
        let mut data = Vec::new();
        File::open(path)
            .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut data))
            .map_err(|e| e.to_string())?;
        Self::parse(&data, book)
    }
}

pub fn export(path: &Path, spaces: &[Workspace]) -> Result<usize, String> {
    if path
        .extension()
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("json"))
    {
        return Err("请使用 .json 扩展名".into());
    }
    let data = serde_json::to_vec_pretty(&Archive {
        format: FORMAT,
        version: 1,
        spaces,
    })
    .map_err(|e| e.to_string())?;
    // Refuse a backup that the reader itself could not open.
    Preview::parse(&data, &Catalog::default())?;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                "文件已存在，请选择其他文件名".to_owned()
            } else {
                err.to_string()
            }
        })?;
    file.write_all(&data)
        .and_then(|()| file.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(spaces.len())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn original_preferences_import_only_metadata_and_keep_active_path() {
        let a = std::env::temp_dir().join("团队 A");
        let b = std::env::temp_dir().join("feature");
        let input = serde_json::json!({
            "Workspaces":[{"Name":"默认空间","ActiveIdx":2,"Repositories":[a,a,b],"Color":4278221015u32,
                          "RestoreOnStartup":false,"DefaultCloneDir":a}],
            "RepositoryNodes":[
                {"Name":"团队","Id":"id","SubNodes":[
                    {"Name":"硬件","SubNodes":[{"Id":a,"Name":"主仓","Bookmark":7,"IsRepository":true}]},
                    {"Name":"离线","Id":b,"IsRepository":true},
                    {"Name":"相对","Id":"../private","IsRepository":true}
                ]}],
            "GitInstallPath":"sensitive-program", "Proxy":"private-password",
            "CustomActions":[{"Command":"run-private-hook"}]
        });
        let source = serde_json::to_vec(&input).unwrap();
        let book = Catalog::default();
        let preview = Preview::parse(&source, &book).unwrap();
        assert!(preview.original);
        assert_eq!(preview.spaces.len(), 2);
        assert_eq!(book.spaces.len(), 1);
        let space = &preview.spaces[1];
        assert_eq!(space.name, "默认空间 (2)");
        assert_eq!(space.clone_dir.as_ref(), Some(&a));
        assert_eq!(space.color, Some(4278221015u32 & 0xffffff));
        assert!(space.start_empty);
        assert_eq!(space.tabs, [a, b]);
        assert_eq!(space.selected, 1);
        assert_eq!(space.repos[0].title(), "主仓");
        assert_eq!(space.repos[0].group, "团队 / 硬件");
        assert!(space.repos[0].pinned);
        assert_eq!(space.repos[0].bookmark, 7);
        assert!(space.repos.iter().all(|item| item.verified_root));
        let serialized = serde_json::to_string(&preview.spaces).unwrap();
        assert!(!serialized.contains("private") && !serialized.contains("sensitive"));
    }
    #[test]
    fn roundtrip_never_overwrites_source_or_activates_an_imported_space() {
        let tmp = std::env::temp_dir().join(format!("exchange-smoke-{}", std::process::id()));
        let file = tmp.join("备份.json");
        fs::create_dir(&tmp).unwrap();
        let mut book = Catalog::default();
        let w = book.active_mut();
        w.file(&tmp, "工作树", "平台").unwrap();
        w.tabs.push(tmp.clone());
        w.fixed.push(tmp.clone());
        export(&file, &book.spaces).unwrap();
        let original = fs::read(&file).unwrap();
        let encoded = std::str::from_utf8(&original).unwrap();
        assert!(encoded.contains("RevGrove.Workspaces"));
        let legacy = tmp.join("legacy.json");
        fs::write(
            &legacy,
            encoded.replace("RevGrove.Workspaces", "SourceGitRust.Workspaces"),
        )
        .unwrap();
        let imported = Preview::read(&legacy, &book).unwrap();
        assert!(!imported.original);
        assert_eq!(imported.spaces, Preview::read(&file, &book).unwrap().spaces);
        fs::remove_file(legacy).unwrap();
        assert!(export(&file, &book.spaces).is_err());
        let preview = Preview::read(&file, &book).unwrap();
        assert!(!preview.original);
        let mut copy = preview.spaces[0].clone();
        copy.name.clone_from(&book.active().name);
        assert_eq!(&copy, book.active());
        assert_eq!(fs::read(&file).unwrap(), original);
        fs::remove_file(file).unwrap();
        fs::remove_dir(tmp).unwrap();
    }
    #[test]
    fn reject_unrecognized_or_unsafe_archives_without_echoing_secrets() {
        for doc in [
            r#"{"format":"RevGrove.Workspaces","version":192}"#,
            r#"{"RepositoryNodes":[{"Id":"relative/file","IsRepository":true}]}"#,
            r#"{"Workspaces":"private-credential"}"#,
            r#"{}"#,
        ] {
            let result = Preview::parse(doc.as_bytes(), &Catalog::default());
            assert!(
                result
                    .err()
                    .is_some_and(|msg| !msg.contains("private-credential"))
            );
        }
        #[cfg(windows)]
        {
            assert!(checked(r"\\.\PhysicalDrive0".into()).is_none());
            assert!(checked(r"C:\tmp\..\else".into()).is_none());
            assert!(checked(r"C:\repo:stream".into()).is_none());
            assert!(checked(r"\\server\share\root".into()).is_some());
        }
    }
}
