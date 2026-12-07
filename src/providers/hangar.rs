//! Hangar, PaperMC's plugin repository (https://hangar.papermc.io/api-docs). No key
//! needed. Plugins for Paper (and its forks), Velocity and Waterfall; files come from
//! hangarcdn.papermc.io, or from the author's own site when the version is external.

use super::{Dependency, FileInfo, Link, Project, ProjectDetail, Provider, SearchPage, SearchQuery, Version};
use crate::ctx::display;
use serde::de::DeserializeOwned;
use serde_json::Value;

const API: &str = "https://hangar.papermc.io/api/v1";
const SITE: &str = "https://hangar.papermc.io";

pub struct Hangar<'a> {
    pub client: &'a reqwest::Client,
    pub user_agent: &'a str,
}

/// Hangar's platform for a server loader; `None` = Hangar has nothing for it.
pub fn platform(loader: Option<&str>) -> Option<&'static str> {
    match loader {
        Some("paper" | "purpur" | "folia") | None => Some("PAPER"),
        Some("velocity") => Some("VELOCITY"),
        Some("waterfall" | "bungeecord") => Some("WATERFALL"),
        _ => None,
    }
}

fn platform_loader(platform: &str) -> Option<&'static str> {
    match platform {
        "PAPER" => Some("paper"),
        "VELOCITY" => Some("velocity"),
        "WATERFALL" => Some("waterfall"),
        _ => None,
    }
}

fn unsupported(loader: Option<&str>) -> anyhow::Error {
    display(format!(
        "Hangar only has Paper, Velocity and Waterfall plugins, not {} plugins.",
        loader.unwrap_or("these")
    ))
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn project(p: &Value) -> Project {
    let owner = s(&p["namespace"]["owner"]);
    let slug = s(&p["namespace"]["slug"]);
    Project {
        provider: Provider::Hangar,
        id: p["id"].as_u64().map(|i| i.to_string()).unwrap_or_default(),
        url: format!("{SITE}/{owner}/{slug}"),
        slug,
        title: s(&p["name"]),
        description: s(&p["description"]),
        author: Some(owner).filter(|o| !o.is_empty()),
        downloads: p["stats"]["downloads"].as_u64().unwrap_or(0),
        follows: p["stats"]["stars"].as_u64().unwrap_or(0),
        icon_url: p["avatarUrl"].as_str().filter(|u| u.starts_with("https://")).map(String::from),
        categories: p["category"].as_str().map(|c| vec![c.replace('_', " ")]).unwrap_or_default(),
        updated: p["lastUpdated"].as_str().map(String::from),
        server_side: None,
    }
}

/// A version, for one platform (Hangar files are per platform).
fn version(v: &Value, platform: &str) -> Version {
    let download = &v["downloads"][platform];
    let file = download["fileInfo"]["name"].as_str().map(|name| FileInfo {
        name: name.to_string(),
        size: download["fileInfo"]["sizeBytes"].as_u64().unwrap_or(0),
        // external versions live on the author's site: download them there
        url: download["downloadUrl"].as_str().filter(|u| u.starts_with("https://")).map(String::from),
        sha1: None,
    });
    let channel = v["channel"]["name"].as_str().unwrap_or_default().to_lowercase();
    Version {
        provider: Provider::Hangar,
        id: v["id"].as_u64().map(|i| i.to_string()).unwrap_or_default(),
        project_id: v["projectId"].as_u64().map(|i| i.to_string()).unwrap_or_default(),
        name: s(&v["name"]),
        version_number: s(&v["name"]),
        version_type: match channel.as_str() {
            "release" => "release",
            "beta" => "beta",
            _ => "alpha",
        }
        .to_string(),
        game_versions: v["platformDependencies"][platform]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default(),
        loaders: platform_loader(platform).map(|l| vec![l.to_string()]).unwrap_or_default(),
        published: v["createdAt"].as_str().map(String::from),
        downloads: v["stats"]["totalDownloads"].as_u64().unwrap_or(0),
        file,
        dependencies: v["pluginDependencies"][platform]
            .as_array()
            .map(|deps| {
                deps.iter()
                    .map(|d| Dependency {
                        project_id: d["projectId"].as_u64().map(|i| i.to_string()),
                        version_id: None,
                        kind: if d["required"].as_bool() == Some(true) { "required" } else { "optional" }.to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// The platform a version has files for: `wanted` if it has one, else its first.
fn version_platform(v: &Value, wanted: Option<&str>) -> String {
    if let Some(w) = wanted
        && v["downloads"].get(w).is_some()
    {
        return w.to_string();
    }
    v["downloads"].as_object().and_then(|d| d.keys().next().cloned()).unwrap_or_else(|| "PAPER".into())
}

impl Hangar<'_> {
    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T, anyhow::Error> {
        let response = self
            .client
            .get(format!("{API}{path}"))
            .query(query)
            .header(reqwest::header::USER_AGENT, self.user_agent)
            .send()
            .await
            .map_err(|e| display(format!("Could not reach Hangar: {e}")))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(display("Hangar does not know this project or version."));
        }
        if !status.is_success() {
            return Err(display(format!("Hangar answered HTTP {}.", status.as_u16())));
        }
        response.json().await.map_err(|e| display(format!("Unexpected answer from Hangar: {e}")))
    }

    pub async fn search(&self, q: &SearchQuery) -> Result<SearchPage, anyhow::Error> {
        if q.modpacks {
            return Err(display("Hangar has no modpacks."));
        }
        let platform = platform(q.loader).ok_or_else(|| unsupported(q.loader))?;
        let mut query = vec![
            ("limit", q.limit.to_string()),
            ("offset", q.offset.to_string()),
            ("platform", platform.to_string()),
        ];
        if !q.query.is_empty() {
            query.push(("query", q.query.clone()));
        }
        if let Some(v) = &q.game_version {
            query.push(("version", v.clone()));
        }
        let sort = match q.sort.as_str() {
            "downloads" => Some("-downloads"),
            "follows" => Some("-stars"),
            "newest" => Some("-newest"),
            "updated" => Some("-updated"),
            // Hangar ranks by the query itself; without one, most downloaded first
            _ if q.query.is_empty() => Some("-downloads"),
            _ => None,
        };
        if let Some(sort) = sort {
            query.push(("sort", sort.to_string()));
        }
        let raw: Value = self.get("/projects", &query).await?;
        Ok(SearchPage {
            hits: raw["result"].as_array().map(|r| r.iter().map(project).collect()).unwrap_or_default(),
            total: raw["pagination"]["count"].as_u64().unwrap_or(0),
            offset: q.offset,
            limit: q.limit,
        })
    }

    pub async fn project(&self, id: &str) -> Result<ProjectDetail, anyhow::Error> {
        let raw: Value = self.get(&format!("/projects/{id}"), &[]).await?;
        let p = project(&raw);
        // the project page, as Markdown
        let body = self.page(&p.slug).await;
        let mut links: Vec<Link> = raw["settings"]["links"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|section| section["links"].as_array().cloned().unwrap_or_default())
            .filter_map(|l| {
                let url = l["url"].as_str().filter(|u| u.starts_with("https://"))?;
                Some(Link { label: s(&l["name"]), url: url.to_string() })
            })
            .collect();
        links.insert(0, Link { label: "Hangar".into(), url: p.url.clone() });
        let platforms = raw["supportedPlatforms"].as_object().cloned().unwrap_or_default();
        let mut game_versions: Vec<String> = platforms
            .values()
            .flat_map(|v| v.as_array().cloned().unwrap_or_default())
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        game_versions.sort();
        game_versions.dedup();
        Ok(ProjectDetail {
            loaders: platforms.keys().filter_map(|k| platform_loader(k)).map(String::from).collect(),
            game_versions,
            project: p,
            body,
            links,
            gallery: vec![],
            distribution_blocked: false,
        })
    }

    async fn page(&self, slug: &str) -> Option<String> {
        let response = self
            .client
            .get(format!("{API}/pages/main/{}", urlencode(slug)))
            .header(reqwest::header::USER_AGENT, self.user_agent)
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.text().await.ok().filter(|t| !t.trim().is_empty())
    }

    pub async fn projects(&self, ids: &[String]) -> Result<Vec<Project>, anyhow::Error> {
        let mut out = Vec::new();
        for id in ids {
            let raw: Value = self.get(&format!("/projects/{id}"), &[]).await?;
            out.push(project(&raw));
        }
        Ok(out)
    }

    pub async fn versions(
        &self,
        project: &str,
        loader: Option<&str>,
        game_version: Option<&str>,
    ) -> Result<Vec<Version>, anyhow::Error> {
        let platform = platform(loader).ok_or_else(|| unsupported(loader))?;
        let mut query = vec![("limit", "25".to_string()), ("platform", platform.to_string())];
        if let Some(v) = game_version {
            query.push(("platformVersion", v.to_string()));
        }
        let raw: Value = self.get(&format!("/projects/{project}/versions"), &query).await?;
        let mut out: Vec<Version> = raw["result"]
            .as_array()
            .map(|r| r.iter().map(|v| version(v, platform)).collect())
            .unwrap_or_default();
        out.sort_by(|a, b| b.published.cmp(&a.published));
        Ok(out)
    }

    pub async fn version(&self, id: &str, loader: Option<&str>) -> Result<Version, anyhow::Error> {
        let raw: Value = self.get(&format!("/versions/{id}"), &[]).await?;
        Ok(version(&raw, &version_platform(&raw, platform(loader))))
    }

    pub async fn versions_by_id(&self, ids: &[String]) -> Result<Vec<Version>, anyhow::Error> {
        let mut out = Vec::new();
        for id in ids {
            out.push(self.version(id, None).await?);
        }
        Ok(out)
    }
}

fn urlencode(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c.to_string() } else { format!("%{:02X}", c as u32) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn platforms() {
        assert_eq!(platform(Some("purpur")), Some("PAPER"));
        assert_eq!(platform(Some("velocity")), Some("VELOCITY"));
        assert_eq!(platform(Some("bungeecord")), Some("WATERFALL"));
        assert_eq!(platform(Some("spigot")), None);
        assert_eq!(platform(Some("fabric")), None);
    }

    #[test]
    fn maps_a_version() {
        let raw = json!({
            "id": 31859, "projectId": 6, "name": "7.4.6", "createdAt": "2026-10-15T03:56:33Z",
            "channel": { "name": "Release" }, "stats": { "totalDownloads": 1132 },
            "downloads": { "PAPER": {
                "fileInfo": { "name": "worldedit-bukkit-7.4.6.jar", "sizeBytes": 7870216 },
                "externalUrl": null,
                "downloadUrl": "https://hangarcdn.papermc.io/plugins/EngineHub/WorldEdit/versions/7.4.6/PAPER/worldedit-bukkit-7.4.6.jar"
            }},
            "platformDependencies": { "PAPER": ["1.21.10", "26.3"] },
            "pluginDependencies": { "PAPER": [{ "name": "X", "projectId": 9, "required": true }] }
        });
        let v = version(&raw, "PAPER");
        assert_eq!((v.id.as_str(), v.project_id.as_str(), v.version_type.as_str()), ("31859", "6", "release"));
        assert_eq!(v.file.as_ref().unwrap().name, "worldedit-bukkit-7.4.6.jar");
        assert!(v.file.as_ref().unwrap().url.as_deref().unwrap().starts_with("https://hangarcdn.papermc.io/"));
        assert_eq!(v.game_versions, vec!["1.21.10", "26.3"]);
        assert_eq!(v.loaders, vec!["paper"]);
        assert_eq!(v.dependencies[0].project_id.as_deref(), Some("9"));
        assert_eq!(version_platform(&raw, Some("VELOCITY")), "PAPER");
    }

    #[test]
    fn external_versions_have_no_url() {
        let raw = json!({ "id": 1, "projectId": 2, "name": "1.0", "channel": { "name": "Beta" },
            "downloads": { "PAPER": { "fileInfo": { "name": "a.jar", "sizeBytes": 1 }, "externalUrl": "https://example.com", "downloadUrl": null } } });
        let v = version(&raw, "PAPER");
        assert!(v.file.unwrap().url.is_none());
        assert_eq!(v.version_type, "beta");
    }

    /// cargo test … -- --ignored live_hangar (needs network)
    #[tokio::test]
    #[ignore]
    async fn live_hangar() {
        let client = reqwest::Client::new();
        let h = Hangar { client: &client, user_agent: "calagopus-modmanager-test" };
        let q = SearchQuery { query: "worldedit".into(), loader: Some("paper"), limit: 5, sort: "relevance".into(), ..Default::default() };
        let page = h.search(&q).await.unwrap();
        println!("hangar: {} hits of {}: {:?}", page.hits.len(), page.total, page.hits.iter().map(|p| &p.title).collect::<Vec<_>>());
        let first = &page.hits[0];
        let detail = h.project(&first.id).await.unwrap();
        println!("detail: {} body={} links={}", detail.project.title, detail.body.as_ref().map_or(0, |b| b.len()), detail.links.len());
        let versions = h.versions(&first.id, Some("paper"), None).await.unwrap();
        let best = super::super::pick_best(versions.clone()).unwrap();
        println!("versions: {}, best {} {:?}", versions.len(), best.version_number, best.file);
        let again = h.version(&best.id, Some("paper")).await.unwrap();
        assert_eq!(again.id, best.id);
        assert_eq!(again.project_id, first.id);
        assert!(best.file.unwrap().url.is_some());
        assert!(h.search(&SearchQuery { loader: Some("spigot"), limit: 5, ..Default::default() }).await.is_err());
    }
}
