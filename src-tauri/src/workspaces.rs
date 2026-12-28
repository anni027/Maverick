//! Per-session workspace mapping: which folder each chat works in.
//!
//! Stored in `<app_data>/session_workspaces.json`:
//! `{ sessions: {id: abs_path}, default: abs_path|null, recent: [abs…] }`.
//! An absent file means today's behavior everywhere (global resolver), so
//! there is no migration. Paths are validated live (must exist, must be a
//! directory); stale entries self-drop on read.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

const WORKSPACES_FILE: &str = "session_workspaces.json";
const MAX_RECENT: usize = 8;

/// Normalize a user-typed workspace location: trims whitespace/quotes, expands
/// `~/…` against the home directory, and converts `file://` URLs to local
/// paths (percent-decoded; `/C:/…` drive form on Windows). Plain paths pass
/// through untouched; remote git URLs are handled by
/// [`resolve_workspace_input`].
pub fn normalize_workspace_input(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'').trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("file://") {
        let rest = &trimmed[7..];
        let path_part = if let Some(after) = rest.strip_prefix("localhost/") {
            format!("/{after}")
        } else if rest.starts_with('/') {
            rest.to_string()
        } else {
            // file://server/share/... → UNC-ish //server/share/...
            format!("//{rest}")
        };
        let decoded = urlencoding::decode(&path_part)
            .map(|c| c.into_owned())
            .unwrap_or(path_part);
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            let out = decoded[1..].to_string();
            return if cfg!(windows) {
                out.replace('/', "\\")
            } else {
                out
            };
        }
        if cfg!(windows) && decoded.starts_with("//") {
            return decoded.replace('/', "\\");
        }
        return decoded;
    }
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        if let Some(home) = dirs_next::home_dir() {
            let rest = trimmed[1..].trim_start_matches(['/', '\\']);
            if rest.is_empty() {
                return home.to_string_lossy().into_owned();
            }
            return home.join(rest).to_string_lossy().into_owned();
        }
    }
    trimmed.to_string()
}

/// True when the input looks like a remote git repository URL (https/http,
/// ssh, git://, or scp-style `git@host:owner/repo`).
pub fn looks_like_git_url(raw: &str) -> bool {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return false;
    }
    s.starts_with("git@")
        || s.starts_with("https://")
        || s.starts_with("http://")
        || s.starts_with("ssh://")
        || s.starts_with("git://")
        || s.starts_with("git+https://")
}

fn repo_dir_name(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    let last = trimmed.rsplit(['/', ':']).next().unwrap_or("repo");
    let last = last.strip_suffix(".git").unwrap_or(last);
    let clean: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let clean = clean.trim_matches(['.', '-']).to_string();
    if clean.is_empty() {
        "repo".to_string()
    } else {
        clean.chars().take(48).collect()
    }
}

fn url_short_hash(url: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut hasher);
    format!("{:08x}", hasher.finish() as u32)
}

/// Resolve a workspace input (local path, `file://` URL, `~/…`, or remote git
/// URL) to a canonical existing folder.
///
/// Local paths are validated as directories. Remote git URLs are shallow-cloned
/// (reused on subsequent picks) into `<app_data>/workspaces/<repo>-<hash>`.
pub async fn resolve_workspace_input(app_data_dir: &Path, raw: &str) -> Result<String, String> {
    let normalized = normalize_workspace_input(raw);
    if normalized.is_empty() {
        return Err("workspace path or URL required".to_string());
    }
    if looks_like_git_url(&normalized) {
        let url = normalized
            .strip_prefix("git+")
            .unwrap_or(&normalized)
            .to_string();
        let base = app_data_dir.join("workspaces");
        std::fs::create_dir_all(&base).map_err(|e| format!("create workspaces dir: {e}"))?;
        let dest = base.join(format!("{}-{}", repo_dir_name(&url), url_short_hash(&url)));
        let dest_str = dest.to_string_lossy().to_string();
        if !dest.join(".git").is_dir() {
            // Partial/failed previous clone left a plain dir: clear it first.
            if dest.exists() {
                let _ = std::fs::remove_dir_all(&dest);
            }
            let mut cmd = tokio::process::Command::new("git");
            cmd.args(["clone", "--depth", "1", "--", &url, &dest_str]);
            #[cfg(windows)]
            {
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            let output = tokio::time::timeout(
                std::time::Duration::from_secs(180),
                cmd.output(),
            )
            .await
            .map_err(|_| format!("git clone timed out for {url}"))?
            .map_err(|e| format!("failed to run git: {e}"))?;
            if !output.status.success() {
                let _ = std::fs::remove_dir_all(&dest);
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let raw_err = if stderr.is_empty() { stdout } else { stderr };
                let detail: String = raw_err.chars().take(400).collect();
                return Err(format!("git clone failed for {url}: {detail}"));
            }
        }
        return WorkspaceStore::validate(&dest_str);
    }
    WorkspaceStore::validate(&normalized)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct WorkspaceMap {
    #[serde(default)]
    sessions: HashMap<String, String>,
    #[serde(default)]
    default: Option<String>,
    #[serde(default)]
    recent: Vec<String>,
}

/// File-backed session → workspace mapping rooted at the app-data dir.
#[derive(Debug, Clone)]
pub struct WorkspaceStore {
    path: PathBuf,
}

/// Serializes load→modify→save. Every mutator rewrites the whole file, so
/// two concurrent ones (switching a workspace while another session is
/// created or deleted) each write back their own snapshot and the loser's
/// change vanishes.
static WORKSPACE_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn write_guard() -> std::sync::MutexGuard<'static, ()> {
    WORKSPACE_WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl WorkspaceStore {
    pub fn new(app_data_dir: &Path) -> Self {
        Self {
            path: app_data_dir.join(WORKSPACES_FILE),
        }
    }

    /// Read the mapping. A file that exists but does not parse is *not*
    /// silently treated as empty: the next save would then rewrite it from
    /// the empty default and every mapping would be lost with no trace. The
    /// unreadable file is parked beside the store instead.
    fn load(&self) -> WorkspaceMap {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) if !text.trim().is_empty() => text,
            _ => return WorkspaceMap::default(),
        };
        match serde_json::from_str::<WorkspaceMap>(&text) {
            Ok(map) => map,
            Err(e) => {
                let name = self
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| WORKSPACES_FILE.to_string());
                let parked = self.path.with_file_name(format!(
                    "{name}.corrupt-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                ));
                tracing::error!(
                    error = %e,
                    path = %self.path.display(),
                    parked = %parked.display(),
                    "session workspace map unreadable; starting fresh"
                );
                if std::fs::rename(&self.path, &parked).is_err() {
                    let _ = std::fs::remove_file(&self.path);
                }
                WorkspaceMap::default()
            }
        }
    }

    fn save(&self, map: &WorkspaceMap) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&self.path, serde_json::to_string_pretty(map)?)?;
        Ok(())
    }

    /// Validate a candidate workspace: must exist and be a directory.
    /// Returns the canonical absolute path (forward slashes).
    pub fn validate(path: &str) -> Result<String, String> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err("workspace path required".to_string());
        }
        let canon = Path::new(trimmed)
            .canonicalize()
            .map_err(|_| format!("folder not found: {trimmed}"))?;
        if !canon.is_dir() {
            return Err(format!("not a folder: {trimmed}"));
        }
        Ok(canon.to_string_lossy().replace('\\', "/"))
    }

    fn touch_recent(map: &mut WorkspaceMap, canon: &str) {
        map.recent.retain(|r| r != canon);
        map.recent.insert(0, canon.to_string());
        map.recent.truncate(MAX_RECENT);
    }

    /// Effective override for a session: the mapping, else the stored
    /// default — unless `MAVERICK_WORKSPACE_DIR` is set, which always wins
    /// (explicit launch-time intent). `None` means "use the live global
    /// resolver". Stale entries (moved/deleted folders) self-drop.
    pub fn effective_session_dir(&self, session_id: &str) -> Option<PathBuf> {
        let _write = write_guard();
        let mut map = self.load();
        let mut dirty = false;
        if let Some(raw) = map.sessions.get(session_id).cloned() {
            match Self::validate(&raw) {
                Ok(canon) => return Some(PathBuf::from(canon)),
                Err(_) => {
                    map.sessions.remove(session_id);
                    dirty = true;
                }
            }
        }
        if std::env::var("MAVERICK_WORKSPACE_DIR")
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
        {
            if dirty {
                let _ = self.save(&map);
            }
            return None;
        }
        let out = match map.default.clone() {
            Some(raw) => match Self::validate(&raw) {
                Ok(canon) => Some(PathBuf::from(canon)),
                Err(_) => {
                    map.default = None;
                    dirty = true;
                    None
                }
            },
            None => None,
        };
        if dirty {
            let _ = self.save(&map);
        }
        out
    }

    /// Raw mapping for a session (no default fallback), validated live.
    pub fn session_workspace(&self, session_id: &str) -> Option<String> {
        let _write = write_guard();
        let map = self.load();
        let raw = map.sessions.get(session_id)?.clone();
        match Self::validate(&raw) {
            Ok(canon) => Some(canon),
            Err(_) => {
                let mut map = map;
                map.sessions.remove(session_id);
                let _ = self.save(&map);
                None
            }
        }
    }

    /// Set (or clear with `None`) a session's workspace. Returns the
    /// canonical path when set.
    pub fn set_session_workspace(
        &self,
        session_id: &str,
        path: Option<&str>,
    ) -> Result<Option<String>, String> {
        let _write = write_guard();
        let mut map = self.load();
        let out = match path {
            Some(p) => {
                let normalized = normalize_workspace_input(p);
                let canon = Self::validate(&normalized)?;
                map.sessions.insert(session_id.to_string(), canon.clone());
                Self::touch_recent(&mut map, &canon);
                Some(canon)
            }
            None => {
                map.sessions.remove(session_id);
                None
            }
        };
        self.save(&map).map_err(|e| e.to_string())?;
        Ok(out)
    }

    /// Drop a session's mapping (call on session delete).
    pub fn remove_session(&self, session_id: &str) -> Result<()> {
        let _write = write_guard();
        let mut map = self.load();
        if map.sessions.remove(session_id).is_some() {
            self.save(&map)?;
        }
        Ok(())
    }

    /// Stored default workspace, validated live (self-drops when stale).
    pub fn default_workspace(&self) -> Option<String> {
        let _write = write_guard();
        let map = self.load();
        let raw = map.default.clone()?;
        match Self::validate(&raw) {
            Ok(canon) => Some(canon),
            Err(_) => {
                let mut map = map;
                map.default = None;
                let _ = self.save(&map);
                None
            }
        }
    }

    /// Global workspace dir honoring the stored default:
    /// `MAVERICK_WORKSPACE_DIR` → stored default → `<cwd>/workspace`.
    /// This replaces bare `resolve_workspace_dir()` everywhere user-visible.
    pub fn global_dir(&self) -> PathBuf {
        if std::env::var("MAVERICK_WORKSPACE_DIR")
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
        {
            return crate::tools::resolve_workspace_dir();
        }
        if let Some(dir) = self.default_workspace().map(PathBuf::from) {
            return dir;
        }
        crate::tools::resolve_workspace_dir()
    }

    /// Set (or clear with `None`) the default workspace.
    pub fn set_default_workspace(&self, path: Option<&str>) -> Result<Option<String>, String> {
        let _write = write_guard();
        let mut map = self.load();
        let out = match path {
            Some(p) => {
                let normalized = normalize_workspace_input(p);
                let canon = Self::validate(&normalized)?;
                map.default = Some(canon.clone());
                Self::touch_recent(&mut map, &canon);
                Some(canon)
            }
            None => {
                map.default = None;
                None
            }
        };
        self.save(&map).map_err(|e| e.to_string())?;
        Ok(out)
    }

    /// Recent workspaces, pruned to folders that still exist.
    pub fn recent(&self) -> Vec<String> {
        self.load()
            .recent
            .into_iter()
            .filter(|r| Path::new(r).is_dir())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store(name: &str) -> WorkspaceStore {
        let dir = std::env::temp_dir()
            .join("maverick-workspace-tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        WorkspaceStore::new(&dir)
    }

    fn test_folder(store_dir: &std::path::Path, name: &str) -> String {
        let d = store_dir.join(name);
        std::fs::create_dir_all(&d).unwrap();
        d.to_string_lossy().into_owned()
    }

    #[test]
    fn validate_rejects_missing_and_files() {
        assert!(WorkspaceStore::validate("").is_err());
        assert!(WorkspaceStore::validate("/definitely/not/here-xyz").is_err());
        let dir = std::env::temp_dir().join(format!("mws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("f.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(WorkspaceStore::validate(&file.to_string_lossy()).is_err());
        assert!(WorkspaceStore::validate(&dir.to_string_lossy()).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_mapping_round_trip_and_clear() {
        let store = test_store("roundtrip");
        let app = store.path.parent().unwrap();
        let folder = test_folder(app, "proj");
        assert_eq!(store.session_workspace("s1"), None);
        let canon = store
            .set_session_workspace("s1", Some(&folder))
            .unwrap()
            .unwrap();
        assert_eq!(store.session_workspace("s1").as_deref(), Some(canon.as_str()));
        assert!(store.recent().contains(&canon));
        store.set_session_workspace("s1", None).unwrap();
        assert_eq!(store.session_workspace("s1"), None);
    }

    #[test]
    fn stale_entries_self_drop() {
        let store = test_store("stale");
        let app = store.path.parent().unwrap().to_path_buf();
        let folder = test_folder(&app, "gone");
        store.set_session_workspace("s1", Some(&folder)).unwrap();
        std::fs::remove_dir_all(app.join("gone")).unwrap();
        assert_eq!(store.session_workspace("s1"), None);
        // Gone from the file too, not just the read.
        let map: WorkspaceMap =
            serde_json::from_str(&std::fs::read_to_string(&store.path).unwrap()).unwrap();
        assert!(!map.sessions.contains_key("s1"));
    }

    #[test]
    fn default_and_recents() {
        let store = test_store("defaults");
        let app = store.path.parent().unwrap();
        let a = test_folder(app, "a");
        let b = test_folder(app, "b");
        assert_eq!(store.default_workspace(), None);
        store.set_default_workspace(Some(&a)).unwrap();
        store.set_session_workspace("s1", Some(&b)).unwrap();
        assert!(store.default_workspace().is_some());
        let recent = store.recent();
        // Most-recent first, capped and deduped.
        assert_eq!(recent[0], WorkspaceStore::validate(&b).unwrap());
        assert!(recent.len() <= MAX_RECENT);
    }

    #[test]
    fn unreadable_map_is_parked_not_ignored() {
        // Regression: a half-written file used to read as "no mappings", and
        // the next save then rewrote it from that empty default — every
        // session mapping gone with no trace of the old content.
        let store = test_store("corrupt");
        std::fs::write(&store.path, "{ not json").unwrap();
        assert!(store.recent().is_empty());
        let dir = store.path.parent().unwrap();
        let parked: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("session_workspaces.json.corrupt-"))
            .collect();
        assert_eq!(parked.len(), 1, "expected one backup of the bad file");
        assert_eq!(
            std::fs::read_to_string(dir.join(&parked[0])).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn normalize_file_urls_and_detect_git_urls() {
        assert_eq!(normalize_workspace_input("  /tmp/x  "), "/tmp/x");
        let file = if cfg!(windows) {
            "file:///C:/Users/Test%20Dir/proj"
        } else {
            "file:///home/me/My%20Proj"
        };
        let norm = normalize_workspace_input(file);
        if cfg!(windows) {
            assert_eq!(norm, "C:\\Users\\Test Dir\\proj");
        } else {
            assert_eq!(norm, "/home/me/My Proj");
        }
        assert!(looks_like_git_url("https://github.com/owner/repo.git"));
        assert!(looks_like_git_url("git@github.com:owner/repo.git"));
        assert!(!looks_like_git_url("C:\\projects\\repo"));
        assert!(normalize_workspace_input("~/proj").ends_with("proj"));
        assert_eq!(normalize_workspace_input(""), "");
    }

    #[test]
    fn remove_session_drops_mapping() {
        let store = test_store("remove");
        let app = store.path.parent().unwrap();
        let folder = test_folder(app, "proj");
        store.set_session_workspace("s1", Some(&folder)).unwrap();
        store.remove_session("s1").unwrap();
        // Raw file no longer carries it.
        let map: WorkspaceMap =
            serde_json::from_str(&std::fs::read_to_string(&store.path).unwrap()).unwrap();
        assert!(!map.sessions.contains_key("s1"));
    }
}
