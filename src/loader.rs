//! Install a mod loader (or vanilla) on the server without a modpack, and carry the
//! installed mods over: every jar in /mods is looked up for the new loader and Minecraft
//! version, on its own project first and then on the other mod site. Jars that do not
//! carry over are moved into a backup folder, never deleted.
//!
//! Switching the server itself is the modpack route in runtime.rs (move to the matching
//! egg, or set the any-loader egg's variables, and reinstall).

use crate::{
    ctx::{Ctx, display},
    installed::{self, Installed},
    modpack::{Job, Pack},
    providers::{self, Project, Provider, SearchQuery, Version},
    routes::{self, Resolved, fetch_versions},
    runtime,
};
use axum::extract::Path;
use futures_util::{StreamExt, stream};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shared::{
    GetState,
    models::{
        server::{GetServer, GetServerActivityLogger},
        user::{GetPermissionManager, GetUser},
    },
    response::{ApiResponse, ApiResponseResult},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};
use tokio::sync::Mutex;

const JOB: &str = "loader-job";
/// Loaders this feature installs; "vanilla" is plain Minecraft.
pub const TARGETS: [&str; 5] = ["fabric", "forge", "neoforge", "quilt", "vanilla"];
/// Mods plus dependencies one switch may download.
const MAX_INSTALLS: usize = 400;
const LOOKUPS_AT_ONCE: usize = 6;

pub fn label(loader: &str) -> &str {
    match loader {
        "fabric" => "Fabric",
        "forge" => "Forge",
        "neoforge" => "NeoForge",
        "quilt" => "Quilt",
        "vanilla" => "Vanilla",
        other => other,
    }
}

#[derive(Deserialize)]
pub struct LoaderRequest {
    loader: String,
    minecraft: String,
    /// Empty / None = the newest (recommended) loader version.
    #[serde(default)]
    loader_version: Option<String>,
    /// Replace the jars in /mods with their versions for the new loader.
    #[serde(default = "yes")]
    migrate: bool,
    /// Reinstall with every file deleted first.
    #[serde(default)]
    wipe: bool,
}

fn yes() -> bool {
    true
}

struct Checked {
    loader: &'static str,
    minecraft: String,
    loader_version: Option<String>,
}

fn check(data: &LoaderRequest) -> Result<Checked, anyhow::Error> {
    let loader = TARGETS
        .iter()
        .find(|l| l.eq_ignore_ascii_case(data.loader.trim()))
        .copied()
        .ok_or_else(|| display(format!("Mod Manager cannot install the loader \"{}\".", data.loader)))?;
    let minecraft = providers::game_version(&data.minecraft)?;
    let loader_version = match data.loader_version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        None => None,
        Some(v) if v.eq_ignore_ascii_case("latest") => None,
        Some(v) if v.len() <= 60 && v.chars().all(|c| c.is_ascii_alphanumeric() || ".-_+".contains(c)) => {
            Some(v.to_string())
        }
        Some(v) => return Err(display(format!("Invalid loader version \"{v}\"."))),
    };
    if loader == "vanilla" && loader_version.is_some() {
        return Err(display("Vanilla has no loader version."));
    }
    Ok(Checked { loader, minecraft, loader_version })
}

/// The switch in the shape runtime.rs takes (a modpack without files).
fn as_pack(c: &Checked) -> Pack {
    Pack {
        minecraft: Some(c.minecraft.clone()),
        loader: (c.loader != "vanilla").then(|| c.loader.to_string()),
        loader_version: c.loader_version.clone(),
        files: vec![],
        manual: vec![],
        skipped: vec![],
        rejected: vec![],
        overrides: IndexMap::new(),
        override_idents: HashMap::new(),
    }
}

// ------------------------------------------------------------------ alternatives

/// What happens to one installed jar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Alternative {
    pub file: String,
    pub title: String,
    pub icon_url: Option<String>,
    pub enabled: bool,
    /// keep: the jar already runs on the new loader · available: a version for it will be
    /// installed · manual: there is one, but its author blocks app downloads · missing:
    /// nothing for the new loader · unknown: the jar was not recognised
    pub status: String,
    pub provider: Option<Provider>,
    /// The project the replacement comes from (another site's when `elsewhere`).
    pub project_id: Option<String>,
    pub project_title: Option<String>,
    pub elsewhere: bool,
    pub version: Option<Version>,
    pub page: Option<String>,
}

fn runs_on(v: &Version, loader: &str, minecraft: &str) -> bool {
    let compatible = providers::compatible_loaders(loader);
    v.loaders.iter().any(|l| compatible.contains(&l.as_str())) && v.game_versions.iter().any(|g| g == minecraft)
}

/// The same mod on the other site: same slug or same name, with a version for the target.
async fn elsewhere(ctx: &Ctx, project: &Project, loader: &str, minecraft: &str) -> Option<(Project, Version)> {
    let other = match project.provider {
        Provider::Modrinth if ctx.curseforge().is_ok() => Provider::Curseforge,
        Provider::Curseforge if ctx.settings.modrinth_enabled => Provider::Modrinth,
        _ => return None,
    };
    let q = SearchQuery {
        query: project.title.clone(),
        loader: providers::loader(loader).ok(),
        game_version: Some(minecraft.to_string()),
        sort: "relevance".into(),
        limit: 10,
        ..Default::default()
    };
    let page = match other {
        Provider::Modrinth => ctx.modrinth().ok()?.search(&q).await.ok()?,
        _ => ctx.curseforge().ok()?.search(&q).await.ok()?,
    };
    let (slug, title) = (routes::norm(&project.slug), routes::norm(&project.title));
    let hit = page.hits.into_iter().find(|h| routes::norm(&h.slug) == slug || routes::norm(&h.title) == title)?;
    let versions = fetch_versions(ctx, other, &hit.id, Some(loader), Some(minecraft)).await.ok()?;
    let best = providers::pick_best(versions)?;
    Some((hit, best))
}

async fn alternative(ctx: &Ctx, m: &Installed, loader: &str, minecraft: &str) -> Alternative {
    let mut out = Alternative {
        file: m.file.clone(),
        title: m.project.as_ref().map(|p| p.title.clone()).unwrap_or_else(|| m.file.clone()),
        icon_url: m.project.as_ref().and_then(|p| p.icon_url.clone()),
        enabled: m.enabled,
        status: "unknown".into(),
        provider: None,
        project_id: None,
        project_title: None,
        elsewhere: false,
        version: None,
        page: None,
    };
    let (Some(provider), Some(project)) = (m.provider, &m.project) else {
        return out;
    };
    out.page = Some(project.url.clone());
    if loader == "vanilla" {
        out.status = "missing".into();
        return out;
    }
    if let Some(v) = m.version.as_ref().filter(|v| runs_on(v, loader, minecraft)) {
        // the same jar runs on the new loader; known here so a wipe can download it again
        out.status = "keep".into();
        out.provider = Some(provider);
        out.project_id = Some(project.id.clone());
        out.version = Some(v.clone());
        return out;
    }
    let found = match fetch_versions(ctx, provider, &project.id, Some(loader), Some(minecraft)).await {
        Ok(versions) => providers::pick_best(versions).map(|v| (project.clone(), v, false)),
        Err(_) => None,
    };
    let found = match found {
        Some(f) => Some(f),
        None => elsewhere(ctx, project, loader, minecraft).await.map(|(p, v)| (p, v, true)),
    };
    let Some((p, v, other_site)) = found else {
        out.status = "missing".into();
        return out;
    };
    out.status = if v.file.as_ref().is_some_and(|f| f.url.is_some()) { "available" } else { "manual" }.into();
    out.provider = Some(p.provider);
    out.project_id = Some(p.id.clone());
    out.project_title = Some(p.title.clone());
    out.page = Some(p.url.clone());
    out.elsewhere = other_site;
    out.version = Some(v);
    out
}

/// Every jar in /mods and what becomes of it on `loader` / `minecraft`.
async fn alternatives(ctx: &Ctx, loader: &str, minecraft: &str) -> (Vec<Alternative>, Vec<String>) {
    let detected = ctx.detected().await;
    let current = detected.loader.as_deref().filter(|l| !providers::is_plugin_loader(l));
    let list = installed::scan(ctx, Some("mods".into()), current, detected.game_version.as_deref()).await;
    // built up front: a closure in the stream would not be Send for tokio::spawn
    let lookups: Vec<_> = list.mods.iter().map(|m| alternative(ctx, m, loader, minecraft)).collect();
    let found = stream::iter(lookups)
        .buffered(LOOKUPS_AT_ONCE)
        .collect::<Vec<_>>()
        .await;
    (found, list.warnings)
}

// ------------------------------------------------------------------ plan

pub async fn plan(
    state: GetState,
    permissions: GetPermissionManager,
    user: GetUser,
    server: GetServer,
    Path(_server): Path<String>,
    shared::Payload(data): shared::Payload<LoaderRequest>,
) -> ApiResponseResult {
    let ctx = Ctx::manage(state.0, &permissions, &user, server.0).await?;
    let c = check(&data)?;
    let detected = ctx.detected().await;
    let (mods, warnings) = match data.migrate {
        true => alternatives(&ctx, c.loader, &c.minecraft).await,
        false => (vec![], vec![]),
    };

    ApiResponse::new_serialized(json!({
        "loader": c.loader,
        "minecraft": c.minecraft,
        "server": { "loader": detected.loader, "game_version": detected.game_version },
        "switch": match runtime::route(&ctx, &as_pack(&c)).await {
            Ok(route) => json!({ "supported": true, "reason": null, "how": route.describe(&ctx), "admin_can_allow": false }),
            Err(blocked) => json!({
                "supported": false,
                "reason": blocked.reason(),
                "how": null,
                "admin_can_allow": matches!(blocked, runtime::Blocked::NotAllowed(_)) && user.admin,
            }),
        },
        "mods": mods,
        "warnings": warnings,
        "can_switch": runtime::check_permissions(&permissions).is_ok(),
        "can_wipe": runtime::check_wipe_permissions(&permissions).is_ok(),
    }))
    .ok()
}

// ------------------------------------------------------------------ install job

/// Whether a loader install is running on this server (one stuck for an hour does not count).
pub async fn running(ctx: &Ctx) -> bool {
    ctx.peek::<Job>(JOB)
        .await
        .is_some_and(|job| job.state == "running" && chrono::Utc::now().timestamp() - job.started < 3600)
}

async fn save(ctx: &Ctx, job: &Job) {
    ctx.store(JOB, 6 * 3600, job).await;
}

async fn step(ctx: &Ctx, job: &Mutex<Job>, f: impl FnOnce(&mut Job)) {
    let mut j = job.lock().await;
    f(&mut j);
    save(ctx, &j).await;
}

pub async fn install(
    state: GetState,
    permissions: GetPermissionManager,
    user: GetUser,
    server: GetServer,
    logger: GetServerActivityLogger,
    Path(_server): Path<String>,
    shared::Payload(data): shared::Payload<LoaderRequest>,
) -> ApiResponseResult {
    let ctx = Ctx::manage(state.0, &permissions, &user, server.0).await?;
    runtime::check_permissions(&permissions)?;
    if data.wipe {
        runtime::check_wipe_permissions(&permissions)?;
    }
    let c = check(&data)?;
    if running(&ctx).await {
        return Err(display("A loader install is already running on this server.").into());
    }
    if crate::modpack::running(&ctx).await {
        return Err(display("A modpack install is running on this server; wait until it is done.").into());
    }
    // fail now, not in the background, when the server cannot be switched
    let route = runtime::route(&ctx, &as_pack(&c)).await.map_err(|b| display(b.reason().to_string()))?;

    let title = format!("{} for Minecraft {}", label(c.loader), c.minecraft);
    let job = Job {
        state: "running".into(),
        title: title.clone(),
        version: c.loader_version.clone().unwrap_or_else(|| "newest".into()),
        step: "Checking the installed mods".into(),
        phase: if data.migrate { "check".into() } else { "server".into() },
        phases: [data.migrate.then_some("check"), Some("server"), data.migrate.then_some("mods")]
            .into_iter()
            .flatten()
            .map(String::from)
            .collect(),
        started: chrono::Utc::now().timestamp(),
        ..Default::default()
    };
    save(&ctx, &job).await;
    logger
        .log(
            "server:modmanager.loader",
            json!({
                "loader": c.loader, "minecraft": c.minecraft, "loader_version": c.loader_version,
                "migrate": data.migrate, "wipe": data.wipe,
            }),
        )
        .await;

    let (migrate, wipe) = (data.migrate, data.wipe);
    tokio::spawn(async move {
        let job = Arc::new(Mutex::new(job));
        if let Err(e) = run(&ctx, &c, route, migrate, wipe, job.clone()).await {
            let mut j = job.lock().await;
            j.state = "failed".into();
            j.step = e.to_string();
            j.finished = Some(chrono::Utc::now().timestamp());
            save(&ctx, &j).await;
        }
        ctx.forget("installed").await;
        ctx.forget("detected").await;
    });

    ApiResponse::new_serialized(json!({ "started": true })).ok()
}

async fn run(
    ctx: &Ctx,
    c: &Checked,
    route: runtime::Route,
    migrate: bool,
    wipe: bool,
    job: Arc<Mutex<Job>>,
) -> Result<(), anyhow::Error> {
    // look the mods up before anything changes, while the old loader still identifies them
    let plan = match migrate {
        true => {
            let (found, warnings) = alternatives(ctx, c.loader, &c.minecraft).await;
            step(ctx, &job, |j| j.warnings.extend(warnings)).await;
            found
        }
        false => vec![],
    };

    let name = match &route {
        runtime::Route::Jar => format!("Installing {}", label(c.loader)),
        runtime::Route::Egg { name, .. } => format!("Reinstalling the server with the {name} egg (can take a few minutes)"),
    };
    step(ctx, &job, |j| {
        j.phase = "server".into();
        j.step = name;
    })
    .await;
    let mut switched = Vec::new();
    // the egg route wipes as part of its own reinstall
    if wipe && matches!(route, runtime::Route::Jar) {
        runtime::reinstall(ctx, &ctx.server, true).await?;
        switched.push(format!("Reinstalled the server with the {} egg (all files deleted first)", ctx.server.egg.name));
    }
    switched.extend(runtime::apply(ctx, &as_pack(c), &route, wipe).await?);
    step(ctx, &job, |j| j.switched = switched).await;

    if migrate {
        carry_over(ctx, c, &plan, wipe, &job).await?;
    }

    step(ctx, &job, |j| {
        j.state = "done".into();
        j.phase = "done".into();
        j.step = "Done".into();
        j.finished = Some(chrono::Utc::now().timestamp());
    })
    .await;
    Ok(())
}

/// Move the old jars aside and install their versions for the new loader.
async fn carry_over(ctx: &Ctx, c: &Checked, plan: &[Alternative], wipe: bool, job: &Mutex<Job>) -> Result<(), anyhow::Error> {
    const DIR: &str = "mods";
    step(ctx, job, |j| {
        j.phase = "mods".into();
        j.step = "Moving the old mods aside".into();
    })
    .await;
    let keep: HashSet<&str> = plan.iter().filter(|a| a.status == "keep").map(|a| a.file.as_str()).collect();
    let backup = format!("mods-before-{}-{}", c.loader, chrono::Utc::now().format("%Y%m%d-%H%M%S"));
    // after a wipe there is nothing left to move
    let old: Vec<String> = match wipe {
        true => vec![],
        false => ctx
            .files
            .list(DIR)
            .await?
            .unwrap_or_default()
            .iter()
            .filter(|e| installed::is_content_file(e, None) && !keep.contains(e.name.as_str()))
            .map(|e| e.name.clone())
            .collect(),
    };
    if !old.is_empty() {
        let pairs: Vec<(String, String)> =
            old.iter().map(|n| (format!("{DIR}/{n}"), format!("{backup}/{n}"))).collect();
        ctx.files.move_many("/", &pairs).await?;
    }
    if ctx.files.list(DIR).await?.is_none() {
        ctx.files.create_directory(DIR).await?;
    }

    // vanilla loads no mods: moving them aside is all there is to do
    let Ok(loader) = providers::loader(c.loader) else {
        step(ctx, job, |j| {
            j.removed = old.len();
            if !old.is_empty() {
                j.switched.push(format!("Moved the {} mod jars to /{backup}", old.len()));
            }
        })
        .await;
        return Ok(());
    };
    let t = Resolved {
        loader: Some(loader),
        game_version: Some(c.minecraft.clone()),
        directory: Some(DIR.into()),
    };
    let mut mods = installed::scan(ctx, Some(DIR.into()), t.loader, None).await.mods;
    let mut queue: VecDeque<routes::Job> = plan
        .iter()
        // after a wipe the jars that would have been kept are gone too
        .filter(|a| a.status == "available" || (wipe && a.status == "keep"))
        .filter_map(|a| {
            Some(routes::Job {
                provider: a.provider?,
                project_id: a.project_id.clone()?,
                version_id: a.version.as_ref().map(|v| v.id.clone()),
                replace: None,
                required_by: None,
            })
        })
        .collect();
    let mut failed = Vec::new();
    let mut warnings = Vec::new();
    let mut installed = 0;
    let mut seen: HashSet<(Provider, String)> = queue.iter().map(|j| (j.provider, j.project_id.clone())).collect();
    step(ctx, job, |j| {
        j.total = queue.len();
        j.removed = old.len();
        j.step = format!("Installing {} mods for {}", queue.len(), label(c.loader));
    })
    .await;

    let mut done = 0;
    while let Some(next) = queue.pop_front() {
        if installed >= MAX_INSTALLS {
            warnings.push(format!("Stopped after {MAX_INSTALLS} downloads; install the rest from Browse."));
            break;
        }
        let what = next.required_by.clone();
        match routes::install_one(ctx, &t, DIR, &mut mods, &next, false).await {
            Ok(Some((project, version, _, _))) => {
                installed += 1;
                for dep in version.dependencies.iter().filter(|d| d.kind == "required") {
                    let Some(dep_project) = dep.project_id.clone() else { continue };
                    if seen.insert((version.provider, dep_project.clone())) {
                        queue.push_back(routes::Job {
                            provider: version.provider,
                            project_id: dep_project,
                            version_id: None,
                            replace: None,
                            required_by: Some(project.title.clone()),
                        });
                    }
                }
            }
            Ok(None) => {}
            Err(e) => match what {
                Some(parent) => warnings.push(format!("A dependency of {parent}: {e}")),
                None => failed.push(e.to_string()),
            },
        }
        done += 1;
        let total = done + queue.len();
        step(ctx, job, |j| {
            j.done = done;
            j.total = total;
            j.installed = installed;
        })
        .await;
    }

    let left: Vec<&Alternative> =
        plan.iter().filter(|a| matches!(a.status.as_str(), "missing" | "unknown" | "manual")).collect();
    let manual: Vec<Value> = plan
        .iter()
        .filter(|a| a.status == "manual")
        .map(|a| json!({ "path": format!("{DIR}/{}", a.file), "title": a.project_title.as_ref().unwrap_or(&a.title), "page": a.page }))
        .collect();
    step(ctx, job, |j| {
        j.failed.extend(failed);
        j.warnings.extend(warnings);
        j.manual = manual;
        if !old.is_empty() {
            j.switched.push(format!("Moved the {} old mod jars to /{backup}", old.len()));
        }
        if !left.is_empty() {
            j.skipped = left.iter().map(|a| a.title.clone()).collect();
        }
    })
    .await;
    Ok(())
}

pub async fn job(
    state: GetState,
    permissions: GetPermissionManager,
    user: GetUser,
    server: GetServer,
    Path(_server): Path<String>,
) -> ApiResponseResult {
    let ctx = Ctx::view(state.0, &permissions, &user, server.0).await?;
    ApiResponse::new_serialized(json!({ "job": ctx.peek::<Job>(JOB).await })).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(loader: &str, minecraft: &str, version: Option<&str>) -> LoaderRequest {
        LoaderRequest {
            loader: loader.into(),
            minecraft: minecraft.into(),
            loader_version: version.map(String::from),
            migrate: true,
            wipe: false,
        }
    }

    #[test]
    fn checks_requests() {
        let c = check(&req("NeoForge", "1.21.1", Some(" latest "))).unwrap();
        assert_eq!((c.loader, c.minecraft.as_str(), c.loader_version), ("neoforge", "1.21.1", None));
        assert_eq!(check(&req("forge", "1.20.1", Some("47.2.0"))).unwrap().loader_version.as_deref(), Some("47.2.0"));
        assert!(check(&req("paper", "1.21.1", None)).is_err());
        assert!(check(&req("fabric", "1.21.1", Some("0.16; rm -rf /"))).is_err());
        assert!(check(&req("vanilla", "1.21.1", Some("1"))).is_err());
        let pack = as_pack(&check(&req("vanilla", "1.21.1", None)).unwrap());
        assert_eq!((pack.loader, pack.minecraft.as_deref()), (None, Some("1.21.1")));
        // carry_over relies on vanilla not being a mod loader, and on every other target being one
        assert!(providers::loader("vanilla").is_err());
        assert!(TARGETS.iter().filter(|t| **t != "vanilla").all(|t| providers::loader(t).is_ok()));
    }

    fn version(loaders: &[&str], games: &[&str]) -> Version {
        Version {
            provider: Provider::Modrinth,
            id: "v".into(),
            project_id: "p".into(),
            name: "n".into(),
            version_number: "1".into(),
            version_type: "release".into(),
            game_versions: games.iter().map(|s| s.to_string()).collect(),
            loaders: loaders.iter().map(|s| s.to_string()).collect(),
            published: None,
            downloads: 0,
            file: None,
            dependencies: vec![],
        }
    }

    #[test]
    fn multi_loader_jars_are_kept() {
        assert!(runs_on(&version(&["fabric", "forge"], &["1.20.1"]), "forge", "1.20.1"));
        assert!(!runs_on(&version(&["fabric", "forge"], &["1.20.1"]), "forge", "1.21.1"));
        assert!(!runs_on(&version(&["fabric"], &["1.20.1"]), "neoforge", "1.20.1"));
        // Quilt loads Fabric mods
        assert!(runs_on(&version(&["fabric"], &["1.21.1"]), "quilt", "1.21.1"));
    }
}
