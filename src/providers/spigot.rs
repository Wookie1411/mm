//! SpigotMC plugins, through Spiget (https://spiget.org/documentation). No key needed.
//!
//! Spiget mirrors only the newest file of each free plugin on its own CDN; older versions,
//! premium plugins and plugins hosted elsewhere download from spigotmc.org, which sits
//! behind a bot check Wings cannot pass. Those are listed without a download URL, so the
//! page links to SpigotMC instead (like CurseForge files whose authors block downloads).
//! Plugins only state the Minecraft versions they were tested on, so search cannot filter
//! by version.

use super::{FileInfo, Link, Project, ProjectDetail, Provider, SearchPage, SearchQuery, Version};
use crate::ctx::display;
use serde_json::Value;

const API: &str = "https://api.spiget.org/v2";
const SITE: &str = "https://www.spigotmc.org";
const FIELDS: &str = "id,name,tag,icon,downloads,likes,updateDate,releaseDate,testedVersions,file,external,premium,version,author";

pub struct Spigot<'a> {
    pub client: &'a reqwest::Client,
    pub user_agent: &'a str,
}

/// Whether SpigotMC plugins fit a server loader (proxies and Folia have their own APIs).
pub fn supports(loader: Option<&str>) -> bool {
    matches!(loader, None | Some("spigot" | "bukkit" | "paper" | "purpur"))
}

fn unsupported(loader: Option<&str>) -> anyhow::Error {
    display(format!(
        "SpigotMC here covers Spigot / Paper server plugins, not {} plugins.",
        loader.unwrap_or("these")
    ))
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn resource_url(id: u64) -> String {
    format!("{SITE}/resources/{id}/")
}

fn date(unix: &Value) -> Option<String> {
    unix.as_i64().and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| d.to_rfc3339())
}

fn project(r: &Value) -> Project {
    let id = r["id"].as_u64().unwrap_or(0);
    Project {
        provider: Provider::Spigot,
        id: id.to_string(),
        url: resource_url(id),
        slug: id.to_string(),
        title: s(&r["name"]),
        description: s(&r["tag"]),
        author: r["author"]["name"].as_str().map(String::from),
        downloads: r["downloads"].as_u64().unwrap_or(0),
        follows: r["likes"].as_u64().unwrap_or(0),
        icon_url: r["icon"]["url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .map(|_| format!("{API}/resources/{id}/icon/image")),
        categories: vec![],
        updated: date(&r["updateDate"]),
        server_side: None,
    }
}

/// Whether Spiget can hand out this plugin's file (free, a jar, hosted on SpigotMC).
fn downloadable(r: &Value) -> bool {
    r["premium"].as_bool() != Some(true)
        && r["external"].as_bool() != Some(true)
        && r["file"]["type"].as_str() == Some(".jar")
}

fn file_size(r: &Value) -> u64 {
    let size = r["file"]["size"].as_f64().unwrap_or(0.0);
    let unit = match r["file"]["sizeUnit"].as_str().unwrap_or_default() {
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    (size * unit) as u64
}

/// A file name for a plugin jar (Spiget does not give one).
fn file_name(title: &str, version: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' })
            .collect::<String>()
            .trim_matches(|c| c == '.' || c == '_')
            .chars()
            .take(80)
            .collect()
    };
    let title = clean(title);
    let title = if title.is_empty() { "plugin".to_string() } else { title };
    let version = clean(version);
    if version.is_empty() { format!("{title}.jar") } else { format!("{title}-{version}.jar") }
}

/// A version of resource `r`; only its newest one comes with a download URL.
fn version(r: &Value, v: &Value) -> Version {
    let resource_id = r["id"].as_u64().unwrap_or(0);
    let id = v["id"].as_u64().unwrap_or(0);
    let latest = r["version"]["id"].as_u64() == Some(id);
    let number = s(&v["name"]);
    Version {
        provider: Provider::Spigot,
        id: id.to_string(),
        project_id: resource_id.to_string(),
        name: number.clone(),
        version_number: number.clone(),
        version_type: "release".into(),
        game_versions: if latest {
            r["testedVersions"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default()
        } else {
            vec![]
        },
        loaders: vec!["spigot".into(), "paper".into()],
        published: date(&v["releaseDate"]),
        downloads: v["downloads"].as_u64().unwrap_or(0),
        file: Some(FileInfo {
            name: file_name(r["name"].as_str().unwrap_or_default(), &number),
            size: if latest { file_size(r) } else { 0 },
            url: (latest && downloadable(r)).then(|| format!("{API}/resources/{resource_id}/download")),
            sha1: None,
        }),
        dependencies: vec![],
    }
}

impl Spigot<'_> {
    async fn send(&self, path: &str, query: &[(&str, String)]) -> Result<reqwest::Response, anyhow::Error> {
        let response = self
            .client
            .get(format!("{API}{path}"))
            .query(query)
            .header(reqwest::header::USER_AGENT, self.user_agent)
            .send()
            .await
            .map_err(|e| display(format!("Could not reach Spiget (SpigotMC): {e}")))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(display("SpigotMC does not know this plugin or version."));
        }
        if !status.is_success() {
            return Err(display(format!("Spiget (SpigotMC) answered HTTP {}.", status.as_u16())));
        }
        Ok(response)
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, anyhow::Error> {
        self.send(path, query)
            .await?
            .json()
            .await
            .map_err(|e| display(format!("Unexpected answer from Spiget (SpigotMC): {e}")))
    }

    async fn resource(&self, id: &str) -> Result<Value, anyhow::Error> {
        let mut r = self.get(&format!("/resources/{id}"), &[]).await?;
        // resources only carry the author's id
        if let Some(author) = r["author"]["id"].as_u64()
            && let Ok(a) = self.get(&format!("/authors/{author}"), &[("fields", "name".into())]).await
        {
            r["author"]["name"] = a["name"].clone();
        }
        Ok(r)
    }

    pub async fn search(&self, q: &SearchQuery) -> Result<SearchPage, anyhow::Error> {
        if q.modpacks {
            return Err(display("SpigotMC has no modpacks."));
        }
        if !supports(q.loader) {
            return Err(unsupported(q.loader));
        }
        let limit = q.limit.max(1);
        let mut query = vec![
            ("size", limit.to_string()),
            ("page", (q.offset / limit + 1).to_string()),
            ("fields", FIELDS.to_string()),
        ];
        let sort = match q.sort.as_str() {
            "downloads" => Some("-downloads"),
            "follows" => Some("-likes"),
            "newest" => Some("-releaseDate"),
            "updated" => Some("-updateDate"),
            _ if q.query.is_empty() => Some("-downloads"),
            _ => None,
        };
        if let Some(sort) = sort {
            query.push(("sort", sort.into()));
        }
        let path = if q.query.trim().is_empty() {
            "/resources".to_string()
        } else {
            query.push(("field", "name".into()));
            format!("/search/resources/{}", urlencode(q.query.trim()))
        };
        let response = match self.send(&path, &query).await {
            Ok(r) => r,
            // Spiget answers 404 when a search finds nothing
            Err(_) if !q.query.trim().is_empty() => {
                return Ok(SearchPage { hits: vec![], total: 0, offset: q.offset, limit: q.limit });
            }
            Err(e) => return Err(e),
        };
        let total = response
            .headers()
            .get("x-total")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let raw: Value = response.json().await.map_err(|e| display(format!("Unexpected answer from Spiget: {e}")))?;
        Ok(SearchPage {
            hits: raw.as_array().map(|r| r.iter().map(project).collect()).unwrap_or_default(),
            total,
            offset: q.offset,
            limit: q.limit,
        })
    }

    pub async fn project(&self, id: &str) -> Result<ProjectDetail, anyhow::Error> {
        let r = self.resource(id).await?;
        let p = project(&r);
        let mut links = vec![Link { label: "SpigotMC".into(), url: p.url.clone() }];
        for (label, key) in [("Source", "sourceCodeLink"), ("Donate", "donationLink")] {
            if let Some(url) = r[key].as_str().filter(|u| u.starts_with("https://")) {
                links.push(Link { label: label.into(), url: url.into() });
            }
        }
        if let Some(url) = r["file"]["externalUrl"].as_str().filter(|u| u.starts_with("https://")) {
            links.push(Link { label: "Download (external)".into(), url: url.into() });
        }
        Ok(ProjectDetail {
            game_versions: r["testedVersions"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            loaders: vec!["spigot".into(), "paper".into()],
            distribution_blocked: !downloadable(&r),
            // SpigotMC descriptions are HTML; the page links to SpigotMC instead
            body: None,
            gallery: vec![],
            links,
            project: p,
        })
    }

    pub async fn projects(&self, ids: &[String]) -> Result<Vec<Project>, anyhow::Error> {
        let mut out = Vec::new();
        for id in ids {
            out.push(project(&self.resource(id).await?));
        }
        Ok(out)
    }

    pub async fn versions(&self, project: &str, loader: Option<&str>) -> Result<Vec<Version>, anyhow::Error> {
        if !supports(loader) {
            return Err(unsupported(loader));
        }
        let r = self.get(&format!("/resources/{project}"), &[]).await?;
        let raw = self
            .get(
                &format!("/resources/{project}/versions"),
                &[("size", "50".into()), ("sort", "-releaseDate".into())],
            )
            .await?;
        let mut out: Vec<Version> = raw.as_array().map(|a| a.iter().map(|v| version(&r, v)).collect()).unwrap_or_default();
        out.sort_by(|a, b| b.published.cmp(&a.published));
        Ok(out)
    }

    pub async fn version(&self, project: &str, id: &str) -> Result<Version, anyhow::Error> {
        let r = self.get(&format!("/resources/{project}"), &[]).await?;
        let v = self.get(&format!("/resources/{project}/versions/{id}"), &[]).await?;
        Ok(version(&r, &v))
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn resource(file_type: &str, premium: bool, external: bool) -> Value {
        json!({
            "id": 28140, "name": "LuckPerms", "tag": "A permissions plugin", "downloads": 10, "likes": 2,
            "premium": premium, "external": external, "version": { "id": 648014 },
            "file": { "type": file_type, "size": 1.4, "sizeUnit": "MB" },
            "testedVersions": ["1.21", "26.2"], "icon": { "url": "data/resource_icons/28/28140.jpg" },
            "updateDate": 1718533204
        })
    }

    #[test]
    fn only_the_newest_free_jar_downloads() {
        let r = resource(".jar", false, false);
        let latest = version(&r, &json!({ "id": 648014, "name": "5.5.20", "releaseDate": 1718529600 }));
        let file = latest.file.unwrap();
        assert_eq!(file.url.as_deref(), Some("https://api.spiget.org/v2/resources/28140/download"));
        assert_eq!(file.name, "LuckPerms-5.5.20.jar");
        assert_eq!(file.size, (1.4 * 1024.0 * 1024.0) as u64);
        assert_eq!(latest.game_versions, vec!["1.21", "26.2"]);

        let older = version(&r, &json!({ "id": 1, "name": "5.4" }));
        assert!(older.file.unwrap().url.is_none());

        for r in [resource(".jar", true, false), resource("external", false, true), resource(".zip", false, false)] {
            assert!(version(&r, &json!({ "id": 648014, "name": "1" })).file.unwrap().url.is_none());
        }
    }

    #[test]
    fn maps_a_project() {
        let p = project(&resource(".jar", false, false));
        assert_eq!((p.id.as_str(), p.title.as_str()), ("28140", "LuckPerms"));
        assert_eq!(p.url, "https://www.spigotmc.org/resources/28140/");
        assert_eq!(p.icon_url.as_deref(), Some("https://api.spiget.org/v2/resources/28140/icon/image"));
        assert!(p.updated.is_some());
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_name("World Guard+", "7.0 (beta)"), "World_Guard-7.0__beta.jar");
        assert_eq!(file_name("../evil", ".."), "evil.jar");
        assert_eq!(file_name("", "1.0"), "plugin-1.0.jar");
        assert!(super::super::safe_file_name(&file_name("a/b\\c", "1")).is_ok());
    }

    #[test]
    fn loaders() {
        assert!(supports(Some("paper")) && supports(Some("spigot")) && supports(None));
        assert!(!supports(Some("velocity")) && !supports(Some("fabric")) && !supports(Some("folia")));
    }

    /// cargo test … -- --ignored live_spigot (needs network)
    #[tokio::test]
    #[ignore]
    async fn live_spigot() {
        let client = reqwest::Client::new();
        let sp = Spigot { client: &client, user_agent: "calagopus-modmanager-test" };
        let q = SearchQuery { query: "luckperms".into(), loader: Some("paper"), limit: 5, sort: "relevance".into(), ..Default::default() };
        let page = sp.search(&q).await.unwrap();
        println!("spigot: {} hits of {}: {:?}", page.hits.len(), page.total, page.hits.iter().map(|p| (&p.id, &p.title)).collect::<Vec<_>>());
        let lp = page.hits.iter().find(|p| p.title == "LuckPerms").expect("LuckPerms");
        let detail = sp.project(&lp.id).await.unwrap();
        println!("detail: {} by {:?}, blocked={}", detail.project.title, detail.project.author, detail.distribution_blocked);
        let versions = sp.versions(&lp.id, Some("paper")).await.unwrap();
        let best = super::super::pick_best(versions.clone()).unwrap();
        println!("versions: {}, best {} {:?}", versions.len(), best.version_number, best.file);
        assert!(best.file.as_ref().unwrap().url.is_some());
        assert!(versions.iter().skip(1).all(|v| v.file.as_ref().unwrap().url.is_none()));
        let again = sp.version(&lp.id, &best.id).await.unwrap();
        assert_eq!(again.id, best.id);
        let browse = sp.search(&SearchQuery { loader: Some("paper"), limit: 24, offset: 24, ..Default::default() }).await.unwrap();
        println!("browse page 2: {} hits of {}", browse.hits.len(), browse.total);
        assert_eq!(browse.hits.len(), 24);
        let none = sp.search(&SearchQuery { query: "zzqqxxnonexistent".into(), loader: Some("paper"), limit: 5, ..Default::default() }).await.unwrap();
        assert!(none.hits.is_empty());
    }
}
