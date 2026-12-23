//! The shared rank chart for web-chat's display colors.
//!
//! The file is the repo-root `rank_chart.json`, injected by the supervisor as
//! `COCKATIEL_RANK_CHART`. Numbers (`rank_value`) still do all logic; this only
//! supplies optional per-tier, per-role and per-platform display colors. A
//! missing/invalid color falls back to an empty string (the browser then applies
//! its own default).
//!
//! The chart is re-read whenever the file's mtime changes, so edits are picked
//! up without restarting the module. A failed read/parse keeps the previous
//! chart (or the built-in template on first load).

use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

#[derive(Debug, Clone, Deserialize)]
struct Tier {
    min: f32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    color: String,
}

#[derive(Debug, Clone, Default)]
pub struct RankChart {
    tiers: Vec<Tier>,
    roles: HashMap<String, String>,
    platforms: HashMap<String, String>,
}

impl RankChart {
    pub fn from_json(data: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Chart {
            #[serde(default)]
            tiers: Vec<Tier>,
            #[serde(default)]
            roles: HashMap<String, String>,
            #[serde(default)]
            platforms: HashMap<String, String>,
        }
        let chart: Chart =
            serde_json::from_str(data).map_err(|e| format!("rank_chart.json parse error: {e}"))?;
        let mut tiers = chart.tiers;
        tiers.sort_by(|a, b| a.min.total_cmp(&b.min));
        Ok(Self {
            tiers,
            roles: chart.roles,
            platforms: chart.platforms,
        })
    }

    fn lookup<'a>(map: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
        map.get(key).map(|v| v.trim()).filter(|v| !v.is_empty())
    }

    /// Hex color for the highest tier whose `min <= rank`.
    pub fn color_for_rank(&self, rank: f32) -> Option<&str> {
        let mut color = None;
        for tier in &self.tiers {
            if rank >= tier.min {
                color = Some(tier.color.as_str());
            } else {
                break;
            }
        }
        color.filter(|c| !c.trim().is_empty())
    }

    /// Display tier name for the highest tier whose `min <= rank`.
    pub fn name_for_rank(&self, rank: f32) -> Option<&str> {
        let mut name = None;
        for tier in &self.tiers {
            if rank >= tier.min {
                name = Some(tier.name.as_str());
            } else {
                break;
            }
        }
        name.map(str::trim).filter(|n| !n.is_empty())
    }

    /// Hex color for a role key (`user`/`sponsor`/`mod`/`admin`/`owner`).
    pub fn role_color(&self, role: &str) -> Option<&str> {
        Self::lookup(&self.roles, role)
    }

    /// Hex color for a platform key (e.g. `twitch`).
    pub fn platform_color(&self, platform: &str) -> Option<&str> {
        Self::lookup(&self.platforms, platform)
    }
}

fn chart_path() -> Option<PathBuf> {
    std::env::var("COCKATIEL_RANK_CHART")
        .ok()
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

fn read_chart(path: &Path) -> Option<RankChart> {
    let data = std::fs::read_to_string(path).ok()?;
    RankChart::from_json(&data).ok()
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The loaded chart plus the file mtime it was parsed from, so an edit to
/// `rank_chart.json` is picked up without a restart.
struct ChartState {
    chart: Arc<RankChart>,
    mtime: Option<SystemTime>,
}

static CHART: OnceLock<Mutex<ChartState>> = OnceLock::new();

/// Re-read `path` only when its mtime changed. A failed read/parse keeps the
/// previous chart so display never breaks mid-edit.
fn refresh_state(state: &mut ChartState, path: &Path) {
    let mtime = file_mtime(path);
    if mtime != state.mtime {
        if let Some(fresh) = read_chart(path) {
            state.chart = Arc::new(fresh);
        }
        state.mtime = mtime;
    }
}

fn chart() -> Option<Arc<RankChart>> {
    let path = chart_path()?;
    let state = CHART.get_or_init(|| {
        Mutex::new(ChartState {
            chart: Arc::new(read_chart(&path).unwrap_or_else(default_chart)),
            mtime: file_mtime(&path),
        })
    });
    let mut guard = state.lock().unwrap();
    refresh_state(&mut guard, &path);
    Some(Arc::clone(&guard.chart))
}

/// The built-in mineral template, used when the file is missing/unparseable.
pub fn default_chart() -> RankChart {
    RankChart::from_json(
        r##"{
  "tiers": [
    { "min": 0.0, "color": "#696969" },
    { "min": 0.1, "color": "#808080" },
    { "min": 0.2, "color": "#E6E6E6" },
    { "min": 0.3, "color": "#B87333" },
    { "min": 0.4, "color": "#CD7F32" },
    { "min": 0.5, "color": "#C0C0C0" },
    { "min": 0.6, "color": "#FFD700" },
    { "min": 0.7, "color": "#E5E4E2" },
    { "min": 0.8, "color": "#B9F2FF" },
    { "min": 0.9, "color": "#A8C5CF" }
  ],
  "roles": {
    "user": "#808080",
    "sponsor": "#22C55E",
    "mod": "#3B82F6",
    "admin": "#F59E0B",
    "owner": "#FF0000"
  },
  "platforms": {
    "twitch": "#9146FF",
    "youtube": "#FF0000",
    "kick": "#53FC18",
    "discord": "#5865F2",
    "picarto": "#35A774"
  }
}"##,
    )
    .expect("built-in mineral template must parse")
}

/// Hex color for a 0-1 rank, if the chart specifies one.
pub fn color_for_rank(rank: f32) -> Option<String> {
    let chart = chart()?;
    chart.color_for_rank(rank).map(str::to_string)
}

/// Display tier name for a 0-1 rank, if the chart specifies one.
pub fn name_for_rank(rank: f32) -> Option<String> {
    let chart = chart()?;
    chart.name_for_rank(rank).map(str::to_string)
}

/// Hex color for a role, if the chart specifies one.
pub fn role_color(role: &str) -> Option<String> {
    let chart = chart()?;
    chart.role_color(role).map(str::to_string)
}

/// Hex color for a platform, if the chart specifies one.
pub fn platform_color(platform: &str) -> Option<String> {
    let chart = chart()?;
    chart.platform_color(platform).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn tier_color_uses_highest_min_and_skips_empty() {
        let chart = RankChart::from_json(
            r##"{"tiers":[
                {"name":"opal","min":0.9,"color":"#aabbcc"},
                {"name":"coal","min":0.0,"color":""},
                {"name":"gold","min":0.4,"color":"#ffcc00"}
            ]}"##,
        )
        .unwrap();
        assert_eq!(chart.color_for_rank(0.0), None, "empty color falls back");
        assert_eq!(chart.color_for_rank(0.4), Some("#ffcc00"));
        assert_eq!(chart.color_for_rank(0.95), Some("#aabbcc"));
    }

    #[test]
    fn boundary_mapping_is_half_open() {
        let chart = RankChart::from_json(
            r##"{"tiers":[
                {"name":"coal","min":0.0,"color":"#111111"},
                {"name":"gold","min":0.5,"color":"#ffd700"}
            ]}"##,
        )
        .unwrap();
        assert_eq!(chart.color_for_rank(0.0), Some("#111111"));
        assert_eq!(chart.color_for_rank(0.4999), Some("#111111"));
        assert_eq!(chart.color_for_rank(0.5), Some("#ffd700"));
        assert_eq!(chart.color_for_rank(1.0), Some("#ffd700"));
    }

    #[test]
    fn missing_sections_are_empty_and_lookups_return_none() {
        let chart = RankChart::from_json(r##"{"tiers":[]}"##).unwrap();
        assert_eq!(chart.role_color("owner"), None);
        assert_eq!(chart.platform_color("twitch"), None);
    }

    #[test]
    fn role_and_platform_lookups_use_the_maps() {
        let chart = RankChart::from_json(
            r##"{
                "roles":{"owner":"#FF0000","mod":" #3B82F6 ","sponsor":""},
                "platforms":{"twitch":"#9146FF"}
            }"##,
        )
        .unwrap();
        assert_eq!(chart.role_color("owner"), Some("#FF0000"));
        assert_eq!(chart.role_color("mod"), Some("#3B82F6"), "trimmed");
        assert_eq!(chart.role_color("sponsor"), None, "empty is absent");
        assert_eq!(chart.role_color("admin"), None, "unknown is absent");
        assert_eq!(chart.platform_color("twitch"), Some("#9146FF"));
        assert_eq!(chart.platform_color("kick"), None);
    }

    fn temp_chart_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "cockatiel-rank-chart-{}-{tag}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn reload_picks_up_new_contents_and_keeps_previous_on_parse_failure() {
        let path = temp_chart_path("reload");
        std::fs::write(&path, r##"{"roles":{"owner":"#111111"}}"##).unwrap();

        let mut state = ChartState {
            chart: Arc::new(default_chart()),
            mtime: None,
        };
        refresh_state(&mut state, &path);
        assert_eq!(state.chart.role_color("owner"), Some("#111111"));

        std::fs::write(&path, "not json").unwrap();
        state.mtime = None;
        refresh_state(&mut state, &path);
        assert_eq!(
            state.chart.role_color("owner"),
            Some("#111111"),
            "a parse failure keeps the previous chart"
        );

        std::fs::write(&path, r##"{"roles":{"owner":"#222222"}}"##).unwrap();
        state.mtime = None;
        refresh_state(&mut state, &path);
        assert_eq!(state.chart.role_color("owner"), Some("#222222"));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn default_template_carries_role_and_platform_colors() {
        let chart = default_chart();
        assert_eq!(chart.role_color("owner"), Some("#FF0000"));
        assert_eq!(chart.platform_color("twitch"), Some("#9146FF"));
        assert_eq!(chart.color_for_rank(0.95), Some("#A8C5CF"));
    }
}
