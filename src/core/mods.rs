//! Content management for an instance: mods, resource packs and shaders from
//! Modrinth. Installed files are identified by hash (like Prism does), can be
//! toggled (`.disabled` suffix, like Modrinth App / Prism), removed and
//! updated. Installing resolves required dependencies against the instance's
//! game version and loader first.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest::blocking::Client;

use super::download;
use super::install::InstallProgress;
use super::instance::{self, Instance};
use super::modrinth::{self, Version};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ContentKind {
    Mod,
    ResourcePack,
    Shader,
}

impl ContentKind {
    pub const ALL: [ContentKind; 3] = [ContentKind::Mod, ContentKind::ResourcePack, ContentKind::Shader];

    /// Modrinth `project_type`.
    pub fn project_type(self) -> &'static str {
        match self {
            ContentKind::Mod => "mod",
            ContentKind::ResourcePack => "resourcepack",
            ContentKind::Shader => "shader",
        }
    }

    /// Folder inside the instance's `mines/`.
    pub fn dir_name(self) -> &'static str {
        match self {
            ContentKind::Mod => "mods",
            ContentKind::ResourcePack => "resourcepacks",
            ContentKind::Shader => "shaderpacks",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ContentKind::Mod => "Моды",
            ContentKind::ResourcePack => "Ресурспаки",
            ContentKind::Shader => "Шейдеры",
        }
    }

    /// Only mods depend on the mod loader; packs and shaders just need the game version.
    pub fn uses_loader(self) -> bool {
        self == ContentKind::Mod
    }
}

/// Modrinth loader names usable for this instance (Quilt runs Fabric mods).
pub fn mod_loaders(inst: &Instance) -> Vec<&'static str> {
    match inst.loader.as_str() {
        "fabric" => vec!["fabric"],
        "quilt" => vec!["quilt", "fabric"],
        "forge" => vec!["forge"],
        "neoforge" => vec!["neoforge"],
        _ => Vec::new(),
    }
}

pub fn content_dir(root: &Path, instance_name: &str, kind: ContentKind) -> PathBuf {
    instance::instance_mines(root, instance_name).join(kind.dir_name())
}

/// One file in a content folder.
#[derive(Clone, Debug)]
pub struct InstalledItem {
    pub path: PathBuf,
    pub file_name: String,
    pub enabled: bool,
    pub size: u64,
    pub sha1: String,
    /// Filled in by `identify` for files Modrinth knows.
    pub project_id: Option<String>,
    pub title: Option<String>,
    pub version_number: Option<String>,
    /// Project icon on Modrinth.
    pub icon_url: Option<String>,
}

const DISABLED_SUFFIX: &str = ".disabled";

fn is_content_file(name: &str, kind: ContentKind) -> bool {
    let base = name.strip_suffix(DISABLED_SUFFIX).unwrap_or(name).to_lowercase();
    match kind {
        ContentKind::Mod => base.ends_with(".jar"),
        ContentKind::ResourcePack | ContentKind::Shader => base.ends_with(".zip"),
    }
}

/// List the files of a content folder (sorted by name), hashing each one.
pub fn scan(root: &Path, instance_name: &str, kind: ContentKind) -> Result<Vec<InstalledItem>, String> {
    let dir = content_dir(root, instance_name, kind);
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Не удалось прочитать {}: {e}", dir.display())),
    };
    let mut out = Vec::new();
    for e in rd {
        let e = e.map_err(|e| format!("Не удалось прочитать {}: {e}", dir.display()))?;
        let path = e.path();
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else { continue };
        if !path.is_file() || !is_content_file(&name, kind) {
            continue;
        }
        let sha1 = download::file_sha1(&path)?;
        out.push(InstalledItem {
            enabled: !name.ends_with(DISABLED_SUFFIX),
            size: e.metadata().map(|m| m.len()).unwrap_or(0),
            file_name: name,
            path,
            sha1,
            project_id: None,
            title: None,
            version_number: None,
            icon_url: None,
        });
    }
    out.sort_by(|a, b| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()));
    Ok(out)
}

/// Fill `project_id` / `title` / `version_number` for files Modrinth recognises.
pub fn identify(client: &Client, items: &mut [InstalledItem]) -> Result<(), String> {
    let hashes: Vec<String> = items.iter().map(|i| i.sha1.clone()).collect();
    let by_hash = modrinth::versions_by_hashes(client, &hashes)?;
    let mut ids: Vec<String> = by_hash.values().map(|v| v.project_id.clone()).collect();
    ids.sort();
    ids.dedup();
    let projects: HashMap<String, (String, Option<String>)> = modrinth::get_projects(client, &ids)
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.id, (p.title, p.icon_url)))
        .collect();
    for item in items {
        if let Some(v) = by_hash.get(&item.sha1) {
            item.project_id = Some(v.project_id.clone());
            item.title = projects.get(&v.project_id).map(|p| p.0.clone());
            item.icon_url = projects.get(&v.project_id).and_then(|p| p.1.clone());
            item.version_number = Some(v.version_number.clone());
        }
    }
    Ok(())
}

/// Enable/disable by renaming `x.jar` <-> `x.jar.disabled`. Returns the new path.
pub fn set_enabled(item: &InstalledItem, enabled: bool) -> Result<PathBuf, String> {
    if item.enabled == enabled {
        return Ok(item.path.clone());
    }
    let name = item.file_name.clone();
    let new_name = if enabled {
        name.strip_suffix(DISABLED_SUFFIX).unwrap_or(&name).to_string()
    } else {
        format!("{name}{DISABLED_SUFFIX}")
    };
    let dest = item.path.with_file_name(new_name);
    if dest.exists() {
        return Err(format!("{} уже существует", dest.display()));
    }
    std::fs::rename(&item.path, &dest).map_err(|e| format!("rename {}: {e}", item.path.display()))?;
    Ok(dest)
}

pub fn remove(item: &InstalledItem) -> Result<(), String> {
    std::fs::remove_file(&item.path).map_err(|e| format!("remove {}: {e}", item.path.display()))
}

/// An available newer version of an installed file.
#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub file_name: String,
    pub new_version: Version,
    pub old_version: String,
}

fn update_context(inst: &Instance, kind: ContentKind) -> Result<Vec<&'static str>, String> {
    if inst.game_version.is_empty() || inst.game_version == "latest" {
        return Err("Для обновления нужна точная версия Minecraft в настройках сборки.".into());
    }
    let loaders = if kind.uses_loader() { mod_loaders(inst) } else { Vec::new() };
    if kind.uses_loader() && loaders.is_empty() {
        return Err("Обновление модов требует известного загрузчика Fabric, Quilt, Forge или NeoForge.".into());
    }
    Ok(loaders)
}

/// Ask Modrinth for newer versions of every installed file (by hash), limited
/// to the instance's game version and loader.
pub fn check_updates(client: &Client, items: &[InstalledItem], inst: &Instance, kind: ContentKind) -> Result<Vec<UpdateInfo>, String> {
    let loaders = update_context(inst, kind)?;
    let hashes: Vec<String> = items.iter().map(|i| i.sha1.clone()).collect();
    let current = modrinth::versions_by_hashes(client, &hashes)?;
    let latest = modrinth::latest_versions_for_hashes(client, &hashes, &loaders, &[&inst.game_version])?;
    Ok(items.iter().filter_map(|it| {
        let old = current.get(&it.sha1)?;
        let v = latest.get(&it.sha1)?;
        let already = v.files.iter().any(|f| f.hashes.get("sha1").is_some_and(|h| h.eq_ignore_ascii_case(&it.sha1)));
        (!already && old.project_id == v.project_id && v.id != old.id
            && !old.date_published.is_empty() && v.date_published > old.date_published
            && v.supports(&inst.game_version, &loaders))
            .then(|| UpdateInfo { file_name: it.file_name.clone(), new_version: v.clone(), old_version: old.version_number.clone() })
    }).collect())
}

fn primary_file(v: &Version) -> Result<&modrinth::ProjectFile, String> {
    v.files
        .iter()
        .find(|f| f.primary.unwrap_or(false))
        .or_else(|| v.files.first())
        .ok_or_else(|| "в этой версии нет файлов".to_string())
}

fn set_file(prog: Option<&Arc<InstallProgress>>, name: &str) {
    if let Some(p) = prog {
        if let Ok(mut g) = p.current_file.lock() {
            *g = name.to_string();
        }
    }
}

fn cancel_flag(prog: Option<&Arc<InstallProgress>>) -> Option<&std::sync::atomic::AtomicBool> {
    prog.map(|p| &p.cancelled)
}

/// Download one version's primary file into the content folder (verified by SHA-1).
fn download_version(
    client: &Client,
    dir: &Path,
    v: &Version,
    prog: Option<&Arc<InstallProgress>>,
) -> Result<PathBuf, String> {
    let f = primary_file(v)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let dest = instance::safe_join(dir, &f.filename)?;
    set_file(prog, &f.filename);
    let sha1 = f.hashes.get("sha1").map(|h| h.to_lowercase());
    download::download_file_ex(client, &f.url, &dest, sha1.as_deref(), cancel_flag(prog), None)?;
    Ok(dest)
}

/// Replace an installed file with a newer version; the old file is removed
/// only after the new one is verified. A disabled file stays disabled.
pub fn apply_update(
    client: &Client,
    root: &Path,
    inst: &Instance,
    kind: ContentKind,
    item: &InstalledItem,
    new_version: &Version,
    prog: Option<&Arc<InstallProgress>>,
) -> Result<PathBuf, String> {
    let plan = plan_updates(client, root, inst, kind, &[(item.clone(), new_version.clone())])?;
    let name = update_filename(new_version, item.enabled, kind)?;
    execute_updates(client, root, inst, &plan, prog)?;
    Ok(content_dir(root, &inst.name, kind).join(name))
}

/// A reviewed, immutable update plan. Unknown local files are never replaced.
#[derive(Clone, Debug)]
pub struct UpdatePlan {
    pub changes: Vec<UpdateChange>,
    pub notes: Vec<String>,
    kind: ContentKind,
    instance: Instance,
    snapshot: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct UpdateChange {
    pub old: Option<InstalledItem>,
    pub version: Version,
    pub enabled: bool,
}

fn update_filename(v: &Version, enabled: bool, kind: ContentKind) -> Result<String, String> {
    let f = primary_file(v)?;
    let name = &f.filename;
    if name.contains(['/', '\\', ':']) || name.ends_with(['.', ' '])
        || name.ends_with(DISABLED_SUFFIX) || !is_content_file(name, kind)
        || !f.hashes.get("sha1").is_some_and(|h| h.len() == 40 && h.bytes().all(|c| c.is_ascii_hexdigit())) {
        return Err(format!("Небезопасное имя или отсутствует SHA-1: {name}"));
    }
    instance::safe_join(Path::new("."), name)?;
    Ok(if enabled { name.clone() } else { format!("{name}{DISABLED_SUFFIX}") })
}

fn snapshot(items: &[InstalledItem]) -> Vec<(String, String)> {
    items.iter().map(|i| (i.file_name.clone(), i.sha1.clone())).collect()
}

/// Resolve required dependencies and validate the complete resulting active graph,
/// including reverse dependencies. Pinned conflicts are errors, not guesses.
pub fn plan_updates(
    client: &Client, root: &Path, inst: &Instance, kind: ContentKind,
    pairs: &[(InstalledItem, Version)],
) -> Result<UpdatePlan, String> {
    let loaders = update_context(inst, kind)?;
    if pairs.is_empty() { return Err("Не выбраны обновления.".into()); }
    let present = scan(root, &inst.name, kind)?;
    let hashes = present.iter().map(|i| i.sha1.clone()).collect::<Vec<_>>();
    let known = modrinth::versions_by_hashes(client, &hashes)?;
    build_update_plan(root, inst, kind, pairs, &present, &known,
        |id| modrinth::get_version(client, id),
        |pid| modrinth::get_versions_for(client, pid, &inst.game_version, &loaders))
}

fn build_update_plan(
    root: &Path, inst: &Instance, kind: ContentKind, pairs: &[(InstalledItem, Version)],
    present: &[InstalledItem], known: &HashMap<String, Version>,
    get_version: impl Fn(&str) -> Result<Version, String>,
    get_versions: impl Fn(&str) -> Result<Vec<Version>, String>,
) -> Result<UpdatePlan, String> {
    let loaders = update_context(inst, kind)?;
    let mut state: HashMap<String, (Version, bool)> = HashMap::new();
    let mut notes = Vec::new();
    for item in present {
        if let Some(v) = known.get(&item.sha1) {
            if state.insert(v.project_id.clone(), (v.clone(), item.enabled)).is_some() {
                return Err(format!("Несколько файлов проекта {}: сначала устраните дубликаты.", v.project_id));
            }
        } else {
            notes.push(format!("{}: неизвестен Modrinth, остаётся без изменений; его совместимость не проверена.", item.file_name));
        }
    }
    let mut changes = Vec::new();
    let mut selected = HashSet::new();
    for (item, requested) in pairs {
        if !present.iter().any(|i| i.path == item.path && i.sha1 == item.sha1 && i.enabled == item.enabled) {
            return Err(format!("{} изменён. Обновите список.", item.file_name));
        }
        let old = known.get(&item.sha1).ok_or_else(|| format!("{} не найден на Modrinth", item.file_name))?;
        let v = get_version(&requested.id)?;
        if v.project_id != old.project_id || !v.supports(&inst.game_version, &loaders) {
            return Err(format!("{}: версия не совместима с Minecraft {} / {}", item.file_name, inst.game_version, inst.loader));
        }
        if !selected.insert(v.project_id.clone()) { return Err("Проект выбран дважды.".into()); }
        update_filename(&v, item.enabled, kind)?;
        state.insert(v.project_id.clone(), (v.clone(), item.enabled));
        if !item.enabled { notes.push(format!("{} останется выключенным; зависимости не активируются.", item.file_name)); }
        changes.push(UpdateChange { old: Some(item.clone()), version: v, enabled: item.enabled });
    }
    let mut queue: Vec<Version> = state.values().filter(|(_, on)| *on).map(|(v, _)| v.clone()).collect();
    let mut visited = HashSet::new();
    while let Some(v) = queue.pop() {
        if !visited.insert(v.id.clone()) { continue; }
        if visited.len() > 512 { return Err("Слишком большой граф зависимостей Modrinth.".into()); }
        for dep in &v.dependencies {
            let dep_kind = dep.dependency_type.as_deref().unwrap_or("required");
            if dep_kind != "required" { continue; }
            let pinned = dep.version_id.as_deref().map(|id| get_version(id)).transpose()?;
            let pid = pinned.as_ref().map(|p| p.project_id.as_str()).or(dep.project_id.as_deref())
                .ok_or_else(|| format!("{}: зависимость без project_id и version_id", v.name))?.to_string();
            if pinned.as_ref().is_some_and(|p| dep.project_id.as_ref().is_some_and(|id| id != &p.project_id)) {
                return Err(format!("{}: противоречивые метаданные зависимости", v.name));
            }
            if let Some((installed, enabled)) = state.get(&pid) {
                if !enabled { return Err(format!("{} требует {pid}, но зависимость выключена. Включите её вручную и повторите проверку.", v.name)); }
                if pinned.as_ref().is_some_and(|p| p.id != installed.id) {
                    return Err(format!("{} требует точную версию {} проекта {pid}; выберите согласованные обновления.", v.name, pinned.as_ref().unwrap().version_number));
                }
                if !installed.supports(&inst.game_version, &loaders) {
                    return Err(format!("{}: у зависимости {pid} нет подтверждённой совместимости.", v.name));
                }
                continue;
            }
            let resolved = match pinned {
                Some(p) => p,
                None => get_versions(&pid)?
                    .into_iter().filter(|p| p.project_id == pid && p.supports(&inst.game_version, &loaders))
                    .max_by(|a,b| a.date_published.cmp(&b.date_published))
                    .ok_or_else(|| format!("{}: нет совместимой обязательной зависимости {pid}", v.name))?,
            };
            if !resolved.supports(&inst.game_version, &loaders) { return Err(format!("{}: закреплённая зависимость {pid} несовместима", v.name)); }
            update_filename(&resolved, true, kind)?;
            state.insert(pid, (resolved.clone(), true));
            queue.push(resolved.clone());
            changes.push(UpdateChange { old: None, version: resolved, enabled: true });
        }
    }
    // Check incompatibilities after resolution so newly added dependencies count too.
    for (v, _) in state.values().filter(|(_, on)| *on) {
        for dep in &v.dependencies {
            if dep.dependency_type.as_deref() != Some("incompatible") { continue; }
            if state.values().any(|(other, on)| *on
                && dep.project_id.as_ref().is_none_or(|id| id == &other.project_id)
                && dep.version_id.as_ref().is_none_or(|id| id == &other.id)
                && (dep.project_id.is_some() || dep.version_id.is_some())) {
                return Err(format!("{}: обнаружена несовместимость с установленным модом.", v.name));
            }
        }
    }
    let replaced: HashSet<String> = changes.iter().filter_map(|c| c.old.as_ref().map(|i| i.file_name.to_lowercase())).collect();
    let mut names: HashSet<String> = present.iter().filter(|i| !replaced.contains(&i.file_name.to_lowercase())).map(|i| i.file_name.to_lowercase()).collect();
    let dir = content_dir(root, &inst.name, kind);
    for c in &changes {
        let name = update_filename(&c.version, c.enabled, kind)?;
        if !names.insert(name.to_lowercase()) || (dir.join(&name).exists() && !replaced.contains(&name.to_lowercase())) {
            return Err(format!("Файл {name} уже существует или выбран дважды."));
        }
    }
    notes.push("Необязательные/встроенные зависимости не устанавливаются. Совместимость подтверждается только метаданными Modrinth, не запуском игры.".into());
    Ok(UpdatePlan { changes, notes, kind, instance: inst.clone(), snapshot: snapshot(present) })
}

/// Download everything outside the live folder, then commit with rollback on I/O
/// failure. A capsule is mandatory even when automatic launch capsules are off.
pub fn execute_updates(client: &Client, root: &Path, inst: &Instance, plan: &UpdatePlan, prog: Option<&Arc<InstallProgress>>) -> Result<String, String> {
    if inst.name != plan.instance.name || inst.game_version != plan.instance.game_version || inst.loader != plan.instance.loader {
        return Err("Настройки сборки изменились. Проверьте обновления заново.".into());
    }
    if super::launch::is_running(&inst.name) { return Err("Сначала остановите игру.".into()); }
    let verify = || -> Result<(), String> {
        if snapshot(&scan(root, &inst.name, plan.kind)?) != plan.snapshot { return Err("Список файлов изменился. Проверьте обновления заново.".into()); }
        if cancel_flag(prog).is_some_and(|p| p.load(std::sync::atomic::Ordering::Relaxed)) { return Err("Cancelled".into()); }
        Ok(())
    };
    verify()?;
    set_file(prog, "Создание обязательной капсулы перед обновлением…");
    let capsule = super::capsules::create(root, inst, "Перед обновлением Modrinth", false)
        .map_err(|e| format!("Капсула не создана, обновление запрещено: {e}"))?;
    let result = (|| {
        verify()?;
        let dir = content_dir(root, &inst.name, plan.kind);
        let stage = instance::instance_mines(root, &inst.name).join(format!(".mod-update-{}", capsule.id));
        std::fs::create_dir(&stage).map_err(|e| format!("Подготовка обновления: {e}"))?;
        let work = (|| {
            let mut ready = Vec::new();
            if let Some(p) = prog {
                p.total.store(plan.changes.len() as u64, std::sync::atomic::Ordering::Relaxed);
                p.current.store(0, std::sync::atomic::Ordering::Relaxed);
            }
            for (n, c) in plan.changes.iter().enumerate() {
                let sub = stage.join(n.to_string());
                let path = download_version(client, &sub, &c.version, prog).map_err(|e| format!("{}: {e}", c.version.name))?;
                ready.push((path, dir.join(update_filename(&c.version, c.enabled, plan.kind)?)));
                if let Some(p) = prog { p.current.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
            }
            verify()?;
            set_file(prog, "Применение проверенных файлов (не закрывайте лаунчер)…");
            let originals: Vec<PathBuf> = plan.changes.iter().filter_map(|c| c.old.as_ref().map(|i| i.path.clone())).collect();
            commit_updates(&stage, &originals, &ready)
        })();
        // Preserve recovery files if the filesystem also refused rollback.
        if work.as_ref().err().is_some_and(|e| e.contains("Откат файлов не завершён")) { return Err(work.unwrap_err()); }
        let cleanup = std::fs::remove_dir_all(&stage);
        work?;
        Ok(format!("Обновлено/добавлено: {}. Капсула: {}. Ручной откат: сборка → Капсулы → Обновить список → Восстановить.{}", plan.changes.len(), capsule.id,
            cleanup.err().map(|e| format!(" Не удалось удалить рабочую папку {}: {e}", stage.display())).unwrap_or_default()))
    })();
    result.map_err(|e| format!("{e}\nКапсула {} сохранена. Для ручного отката откройте «Капсулы» этой сборки и обновите список.", capsule.id))
}

fn commit_updates(stage: &Path, originals: &[PathBuf], ready: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let mut backups = Vec::new();
    let mut placed = Vec::new();
    let result = (|| {
        for (n, old) in originals.iter().enumerate() {
            let backup = stage.join(format!("original-{n}"));
            std::fs::rename(old, &backup).map_err(|e| format!("Сохранение {}: {e}", old.display()))?;
            backups.push((backup, old.clone()));
        }
        for (src, dest) in ready {
            if dest.exists() { return Err(format!("Назначение {} занято", dest.display())); }
            std::fs::rename(src, dest).map_err(|e| format!("Замена {}: {e}", dest.display()))?;
            placed.push(dest.clone());
        }
        Ok(())
    })();
    if let Err(e) = result {
        let mut errors = Vec::new();
        for p in placed.iter().rev() { if let Err(e) = std::fs::remove_file(p) { errors.push(e.to_string()); } }
        for (backup, old) in backups.iter().rev() { if let Err(e) = std::fs::rename(backup, old) { errors.push(e.to_string()); } }
        return Err(if errors.is_empty() { format!("{e}; исходные файлы восстановлены.") }
            else { format!("{e}. Откат файлов не завершён: {}. Рабочие файлы: {}. Используйте капсулу.", errors.join("; "), stage.display()) });
    }
    Ok(())
}

/// What an install would pull in (shown to the user / used by `install`).
#[derive(Debug, Default)]
pub struct InstallPlan {
    /// Required dependencies not yet installed, newest compatible version.
    pub dependencies: Vec<Version>,
    /// Human-readable problems (no compatible version, incompatible mods...).
    pub warnings: Vec<String>,
}

/// Resolve required dependencies of `version` for this instance.
/// `installed_projects` are project ids already present (skipped).
pub fn plan_install(
    client: &Client,
    inst: &Instance,
    kind: ContentKind,
    version: &Version,
    installed_projects: &HashSet<String>,
) -> Result<InstallPlan, String> {
    let mut plan = InstallPlan::default();
    let mut seen: HashSet<String> = installed_projects.clone();
    seen.insert(version.project_id.clone());
    let mut queue: Vec<Version> = vec![version.clone()];
    let loaders = if kind.uses_loader() { mod_loaders(inst) } else { Vec::new() };
    let game = Some(inst.game_version.as_str()).filter(|g| !g.is_empty() && *g != "latest");

    while let Some(cur) = queue.pop() {
        for dep in &cur.dependencies {
            let kind_str = dep.dependency_type.as_deref().unwrap_or("required");
            if kind_str == "incompatible" {
                if let Some(pid) = &dep.project_id {
                    if installed_projects.contains(pid) {
                        plan.warnings.push(format!("несовместим с уже установленным проектом {pid}"));
                    }
                }
                continue;
            }
            if kind_str != "required" {
                continue;
            }
            // a pinned version wins, otherwise the newest compatible one
            let resolved: Result<Option<Version>, String> = match (&dep.version_id, &dep.project_id) {
                (Some(vid), _) => modrinth::get_version(client, vid).map(Some),
                (None, Some(pid)) if !seen.contains(pid) => {
                    let list = match game {
                        Some(g) => modrinth::get_versions_for(client, pid, g, &loaders)?,
                        None => modrinth::get_project_versions(client, pid)?,
                    };
                    Ok(list.into_iter().next())
                }
                _ => Ok(None),
            };
            let pid = dep.project_id.clone().unwrap_or_default();
            match resolved? {
                Some(v) => {
                    if seen.insert(v.project_id.clone()) {
                        queue.push(v.clone());
                        plan.dependencies.push(v);
                    }
                }
                None if !pid.is_empty() && !seen.contains(&pid) => {
                    plan.warnings.push(format!("для зависимости {pid} нет версии под Minecraft {}", inst.game_version));
                }
                None => {}
            }
        }
    }
    Ok(plan)
}

/// Result of an install.
#[derive(Debug, Default)]
pub struct InstallReport {
    pub installed: Vec<String>,
    pub warnings: Vec<String>,
}

/// Install `version` plus its required dependencies into the instance.
pub fn install(
    client: &Client,
    root: &Path,
    inst: &Instance,
    kind: ContentKind,
    version: &Version,
    prog: Option<&Arc<InstallProgress>>,
) -> Result<InstallReport, String> {
    if kind == ContentKind::Mod && mod_loaders(inst).is_empty() {
        return Err("У этой сборки нет загрузчика (vanilla) — моды работать не будут. Создайте сборку с Fabric, Quilt, Forge или NeoForge.".into());
    }
    let dir = content_dir(root, &inst.name, kind);
    let mut present = scan(root, &inst.name, kind)?;
    let _ = identify(client, &mut present); // best effort: skip dependencies already installed
    let installed_projects: HashSet<String> = present.iter().filter_map(|i| i.project_id.clone()).collect();

    let plan = plan_install(client, inst, kind, version, &installed_projects)?;
    let mut report = InstallReport { installed: Vec::new(), warnings: plan.warnings };

    if let Some(p)=prog {
        p.total.store((plan.dependencies.len()+1) as u64,std::sync::atomic::Ordering::Relaxed);
        p.current.store(0,std::sync::atomic::Ordering::Relaxed);
    }
    for v in std::iter::once(version).chain(plan.dependencies.iter()) {
        if let Some(p) = prog {
            if p.cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
        }
        let dest = download_version(client, &dir, v, prog)?;
        report.installed.push(dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        if let Some(p)=prog {p.current.fetch_add(1,std::sync::atomic::Ordering::Relaxed);}
    }
    Ok(report)
}

/// The newest version of a project that fits the instance (game version and loader).
pub fn newest_fitting(client: &Client, inst: &Instance, kind: ContentKind, project_id: &str) -> Result<Option<Version>, String> {
    let list = if inst.game_version.is_empty() || inst.game_version == "latest" {
        modrinth::get_project_versions(client, project_id)?
    } else {
        let loaders = if kind.uses_loader() { mod_loaders(inst) } else { Vec::new() };
        modrinth::get_versions_for(client, project_id, &inst.game_version, &loaders)?
    };
    Ok(list.into_iter().max_by(|a, b| a.date_published.cmp(&b.date_published)))
}

/// One project to put into an instance: a chosen version, or the newest one that fits.
#[derive(Clone, Debug)]
pub struct Want {
    pub kind: ContentKind,
    pub project_id: String,
    pub title: String,
    pub version: Option<Version>,
}

/// Install several projects one after another. A project that cannot be installed
/// is reported in `warnings` and does not stop the others (a cancel does).
pub fn install_many(
    client: &Client,
    root: &Path,
    inst: &Instance,
    wants: &[Want],
    prog: Option<&Arc<InstallProgress>>,
) -> Result<InstallReport, String> {
    let mut report = InstallReport::default();
    for w in wants {
        let version = match &w.version {
            Some(v) => Some(v.clone()),
            None => match newest_fitting(client, inst, w.kind, &w.project_id) {
                Ok(v) => v,
                Err(e) => {
                    report.warnings.push(format!("{}: {e}", w.title));
                    continue;
                }
            },
        };
        let Some(version) = version else {
            report.warnings.push(format!("{}: нет версии под Minecraft {}", w.title, inst.game_version));
            continue;
        };
        // a project that is already in the instance is updated in place, never copied
        let mut present = scan(root, &inst.name, w.kind).unwrap_or_default();
        let _ = identify(client, &mut present);
        if let Some(item) = present.iter().find(|i| i.project_id.as_deref() == Some(version.project_id.as_str())) {
            let same = version.files.iter().any(|f| f.hashes.get("sha1").is_some_and(|h| h.eq_ignore_ascii_case(&item.sha1)));
            if same {
                continue;
            }
            match apply_update(client, root, inst, w.kind, item, &version, prog) {
                Ok(path) => report.installed.push(path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                Err(e) if e == "Cancelled" => return Err(e),
                Err(e) => report.warnings.push(format!("{}: {e}", w.title)),
            }
            continue;
        }
        match install(client, root, inst, w.kind, &version, prog) {
            Ok(r) => {
                report.installed.extend(r.installed);
                report.warnings.extend(r.warnings);
            }
            Err(e) if e == "Cancelled" => return Err(e),
            Err(e) => report.warnings.push(format!("{}: {e}", w.title)),
        }
    }
    if report.installed.is_empty() && !report.warnings.is_empty() {
        return Err(report.warnings.join("; "));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = PathBuf::from("target").join(format!("lc-mods-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn version(id: &str, filename: &str, url: &str, data: &[u8]) -> Version {
        use sha1::{Digest, Sha1};
        serde_json::from_value(serde_json::json!({
            "id": id, "project_id": id.split('-').next().unwrap(), "name": id,
            "version_number": id, "version_type": "release", "game_versions": ["1.21"],
            "loaders": ["fabric"], "date_published": "2026-11-01T00:00:00Z",
            "files": [{"filename":filename,"url":url,"primary":true,"hashes":{"sha1":hex::encode(Sha1::digest(data))}}]
        })).unwrap()
    }

    #[test]
    fn update_compatibility_requires_explicit_metadata() {
        let mut inst = Instance { game_version: "latest".into(), loader: "fabric".into(), ..Default::default() };
        assert!(update_context(&inst, ContentKind::Mod).is_err());
        inst.game_version = "1.21".into(); inst.loader = "vanilla".into();
        assert!(update_context(&inst, ContentKind::Mod).is_err());
        let mut v = version("a-new", "a.jar", "", b"new");
        assert!(v.supports("1.21", &["fabric"]));
        assert!(!v.supports("1.20", &["fabric"]));
        assert!(!v.supports("1.21", &["forge"]));
        v.loaders.clear();
        assert!(!v.supports("1.21", &["fabric"]));
        assert!(update_filename(&version("a", "..\\a.jar", "", b"x"), true, ContentKind::Mod).is_err());
    }

    #[test]
    fn update_plan_dependencies_pins_disabled_and_reverse_constraints() {
        let root=tmp("plan");
        let inst=Instance {name:"i".into(),game_version:"1.21".into(),loader:"fabric".into(),..Default::default()};
        let dir=content_dir(&root,&inst.name,ContentKind::Mod); std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.jar"),b"old").unwrap();
        let mut items=scan(&root,&inst.name,ContentKind::Mod).unwrap();
        let old=version("a-old","a.jar","",b"old");
        let dep=version("b-pinned","b.jar","",b"dep");
        let mut new=version("a-new","a.jar","",b"new");
        new.dependencies=vec![modrinth::Dependency {project_id:Some("b".into()),version_id:Some(dep.id.clone()),dependency_type:Some("required".into())}];
        let mut known=HashMap::from([(items[0].sha1.clone(),old.clone())]);
        let get=|id:&str| if id==new.id {Ok(new.clone())} else {Ok(dep.clone())};
        let plan=build_update_plan(&root,&inst,ContentKind::Mod,&[(items[0].clone(),new.clone())],&items,&known,get,|_|Ok(vec![])).unwrap();
        assert_eq!(plan.changes.len(),2);
        assert!(plan.changes.iter().any(|c|c.old.is_none() && c.version.id==dep.id));
        let mut incompatible=dep.clone(); incompatible.loaders=vec!["forge".into()];
        let err=build_update_plan(&root,&inst,ContentKind::Mod,&[(items[0].clone(),new.clone())],&items,&known,
            |id| if id==new.id {Ok(new.clone())} else {Ok(incompatible.clone())},|_|Ok(vec![])).unwrap_err();
        assert!(err.contains("несовместима"));
        std::fs::write(dir.join("b.jar.disabled"),b"dep").unwrap();
        items=scan(&root,&inst.name,ContentKind::Mod).unwrap(); known.insert(items[1].sha1.clone(),dep.clone());
        let err=build_update_plan(&root,&inst,ContentKind::Mod,&[(items[0].clone(),new.clone())],&items,&known,get,|_|Ok(vec![])).unwrap_err();
        assert!(err.contains("выключена"));
        // A disabled update must not silently enable or add its dependencies.
        items[0].enabled=false;
        let plan=build_update_plan(&root,&inst,ContentKind::Mod,&[(items[0].clone(),new.clone())],&items,&known,get,|_|Ok(vec![])).unwrap();
        assert_eq!(plan.changes.len(),1); assert!(!plan.changes[0].enabled);
        items[0].enabled=true; items[1].enabled=true;
        let mut reverse=dep.clone(); reverse.dependencies=vec![modrinth::Dependency {
            project_id:Some("a".into()),version_id:Some(old.id.clone()),dependency_type:Some("required".into())
        }];
        known.insert(items[1].sha1.clone(),reverse.clone());
        let err=build_update_plan(&root,&inst,ContentKind::Mod,&[(items[0].clone(),new.clone())],&items,&known,
            |id| match id {"a-new"=>Ok(new.clone()),"a-old"=>Ok(old.clone()),_=>Ok(dep.clone())},|_|Ok(vec![])).unwrap_err();
        assert!(err.contains("точную версию"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn update_commit_rolls_back_all_files_on_late_failure() {
        let root = tmp("commit");
        let stage = root.join("stage"); std::fs::create_dir(&stage).unwrap();
        let old = root.join("a.jar"); std::fs::write(&old, b"old").unwrap();
        let new = stage.join("new"); std::fs::write(&new, b"new").unwrap();
        let err = commit_updates(&stage, &[old.clone()], &[(new, old.clone()), (stage.join("missing"), root.join("b.jar"))]).unwrap_err();
        assert!(err.contains("исходные файлы восстановлены"));
        assert_eq!(std::fs::read(&old).unwrap(), b"old");
        assert!(!root.join("b.jar").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn update_transaction_capsule_download_failure_disabled_and_manual_restore() {
        use crate::testsupport::{Mock, route};
        let root = tmp("transaction");
        let inst = Instance { name:"i".into(), game_version:"1.21".into(), loader:"fabric".into(), ..Default::default() };
        let dir = content_dir(&root, &inst.name, ContentKind::Mod); std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.jar.disabled"), b"old-a").unwrap();
        std::fs::write(dir.join("b.jar"), b"old-b").unwrap();
        let items = scan(&root, &inst.name, ContentKind::Mod).unwrap();
        let server = Mock::start();
        server.set(vec![route("/a",200,b"new-a".to_vec()),route("/b",200,b"corrupt".to_vec())]);
        let mut plan = UpdatePlan { kind:ContentKind::Mod, instance:inst.clone(), snapshot:snapshot(&items), notes:vec![], changes:vec![
            UpdateChange {old:Some(items[0].clone()), enabled:false, version:version("a-new","a.jar",&format!("{}/a",server.url()),b"new-a")},
            UpdateChange {old:Some(items[1].clone()), enabled:true, version:version("b-new","b2.jar",&format!("{}/b",server.url()),b"new-b")},
        ]};
        let client = Client::builder().no_proxy().build().unwrap();
        let err = execute_updates(&client,&root,&inst,&plan,None).unwrap_err();
        assert!(err.contains("Капсула"));
        assert_eq!(std::fs::read(dir.join("a.jar.disabled")).unwrap(),b"old-a");
        assert_eq!(std::fs::read(dir.join("b.jar")).unwrap(),b"old-b");
        assert!(!dir.join("b2.jar").exists());
        assert!(!dir.join("a.jar").exists());
        let capsule = super::super::capsules::list(&root,&inst.name).unwrap().remove(0);
        server.set(vec![route("/a",200,b"new-a".to_vec()),route("/b",200,b"new-b".to_vec())]);
        execute_updates(&client,&root,&inst,&plan,None).unwrap();
        assert_eq!(std::fs::read(dir.join("a.jar.disabled")).unwrap(),b"new-a");
        assert!(!dir.join("a.jar").exists());
        assert!(!dir.join("b.jar").exists());
        assert_eq!(std::fs::read(dir.join("b2.jar")).unwrap(),b"new-b");
        super::super::capsules::restore(&root,&inst,&capsule.id).unwrap();
        assert_eq!(std::fs::read(dir.join("a.jar.disabled")).unwrap(),b"old-a");
        assert!(!dir.join("b2.jar").exists());
        std::fs::write(dir.join("b.jar"), b"externally changed").unwrap();
        assert!(execute_updates(&client,&root,&inst,&plan,None).unwrap_err().contains("изменился"));
        plan.snapshot = snapshot(&scan(&root,&inst.name,ContentKind::Mod).unwrap());
        let cancelled = Arc::new(InstallProgress::new()); cancelled.cancelled.store(true,std::sync::atomic::Ordering::Relaxed);
        assert_eq!(execute_updates(&client,&root,&inst,&plan,Some(&cancelled)).unwrap_err(),"Cancelled");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn update_capsule_failure_prevents_download_and_mutation() {
        let root = tmp("capsule-failure");
        let inst = Instance {name:"i".into(),game_version:"1.21".into(),loader:"fabric".into(),..Default::default()};
        let dir = content_dir(&root,&inst.name,ContentKind::Mod); std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.jar"),b"old").unwrap();
        std::fs::write(instance::instance_dir(&root,&inst.name).join("capsules"),b"not a directory").unwrap();
        let items=scan(&root,&inst.name,ContentKind::Mod).unwrap();
        let plan=UpdatePlan {kind:ContentKind::Mod,instance:inst.clone(),snapshot:snapshot(&items),notes:vec![],changes:vec![UpdateChange {
            old:Some(items[0].clone()),enabled:true,version:version("a-new","a.jar","http://127.0.0.1:1/never",b"new")
        }]};
        assert!(execute_updates(&Client::new(),&root,&inst,&plan,None).unwrap_err().contains("Капсула не создана"));
        assert_eq!(std::fs::read(dir.join("a.jar")).unwrap(),b"old");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scan_toggle_remove() {
        let root = tmp("scan");
        let dir = content_dir(&root, "i", ContentKind::Mod);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.jar"), b"aaa").unwrap();
        std::fs::write(dir.join("b.jar.disabled"), b"bbb").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();

        let items = scan(&root, "i", ContentKind::Mod).unwrap();
        assert_eq!(items.len(), 2);
        assert!(items[0].enabled && items[0].file_name == "a.jar");
        assert!(!items[1].enabled && items[1].file_name == "b.jar.disabled");

        let new_path = set_enabled(&items[0], false).unwrap();
        assert!(new_path.ends_with("a.jar.disabled") && new_path.exists() && !dir.join("a.jar").exists());

        let items = scan(&root, "i", ContentKind::Mod).unwrap();
        let back = set_enabled(&items[0], true).unwrap();
        assert!(back.ends_with("a.jar") && back.exists());

        let items = scan(&root, "i", ContentKind::Mod).unwrap();
        remove(&items[0]).unwrap();
        assert_eq!(scan(&root, "i", ContentKind::Mod).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn packs_use_zip_and_own_folder() {
        let root = tmp("packs");
        let dir = content_dir(&root, "i", ContentKind::ResourcePack);
        assert!(dir.ends_with("resourcepacks"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("p.zip"), b"z").unwrap();
        std::fs::write(dir.join("m.jar"), b"j").unwrap();
        assert_eq!(scan(&root, "i", ContentKind::ResourcePack).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn loaders_per_instance() {
        let mut i = Instance::default();
        assert!(mod_loaders(&i).is_empty());
        i.loader = "quilt".into();
        assert_eq!(mod_loaders(&i), vec!["quilt", "fabric"]);
    }
}
