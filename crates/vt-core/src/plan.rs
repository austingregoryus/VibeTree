//! "Free up N GB": everything that could be removed from one drive as a single list, least
//! regret first, with how much each entry adds.
//!
//! The planner only chooses. It deletes nothing and starts nothing: what it picks goes through
//! the same review and the same commands as items the user ticks by hand.
//!
//! Two promises keep its totals honest:
//! - Nothing is counted twice. Entries overlap (a build folder in the temp folder, a cache
//!   inside a folder worth compressing), so each records what it shares with earlier ones.
//! - Entries that destroy something, or whose cost only the user can judge, are listed but
//!   never picked to reach a goal ([`Level::Yours`]).

use serde::Serialize;

use crate::analyze::{self, ArchivePair, StaleInstaller};
use crate::cleanup::{self, Action, Artifact, Item, Suggestion, Tier};
use crate::Tree;

/// How much the user could miss an entry, least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Caches that tools recreate on demand.
    Safe,
    /// Build folders of projects nobody has touched for a while: one command brings them back.
    Rebuild,
    /// Files stay, but take less room: compressed, or kept in OneDrive only.
    Smaller,
    /// Listed, never picked: gone for good, big to download again, or in use.
    Yours,
}

/// Build folders of projects changed more recently than this are the user's call.
const BUILD_STALE_DAYS: i64 = 90;
/// Entries smaller than this only make the list longer.
const MIN_BYTES: u64 = 10 << 20;

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    /// The id the cleanup uses for it: a rule id, `art:<node>`, `compress:<node>`,
    /// `online:<node>`, or `file:<node>` for one that goes to the Recycle Bin.
    pub key: String,
    pub level: Level,
    pub name: String,
    /// What the user gives up, in one line.
    pub cost: String,
    /// Where it is; empty when it isn't one place.
    pub path: String,
    /// What it frees when picked alone.
    pub bytes: u64,
    /// `bytes` is an estimate.
    pub about: bool,
    pub admin: bool,
    /// Picking it frees nothing yet: it goes to the Recycle Bin, or only opens a Windows tool.
    pub later: bool,
    /// Bytes it shares with entries before it in the list: `(key, bytes)`. A total over several
    /// picked entries subtracts each one whose other entry is picked too.
    pub overlaps: Vec<(String, u64)>,
    /// What the drive gains when this and every entry before it that the planner may pick are
    /// picked. 0 for [`Level::Yours`].
    pub reaches: u64,
}

/// What the lists are made from. The build folders, suggestions and files come from a scan and
/// are empty without one.
#[derive(Default)]
pub struct Sources<'a> {
    pub items: &'a [Item],
    pub artifacts: &'a [Artifact],
    pub compress: &'a [Suggestion],
    pub online: &'a [Suggestion],
    pub installers: &'a [StaleInstaller],
    pub archives: &'a [ArchivePair],
}

fn key(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Whether `p` is `dir` or inside it. Both as [`key`] gives them.
fn within(p: &str, dir: &str) -> bool {
    p.strip_prefix(dir).is_some_and(|r| r.is_empty() || r.starts_with('\\'))
}

/// A step while the list is being put together.
struct Draft {
    step: Step,
    paths: Vec<String>,
    /// What its folders take now; more than `bytes` for compression.
    size: u64,
    /// The overlaps between rules, already measured by the cleanup scan.
    rules: Vec<(String, u64)>,
}

/// Everything that would give space back on `drive` (`C:`), in the order the planner picks it.
/// Rules that reach onto another drive as well are left out: how much of them is on this one
/// isn't known.
pub fn steps(drive: &str, src: &Sources, now: i64) -> Vec<Step> {
    let mut out: Vec<Draft> = Vec::new();
    let prefix = format!("{}\\", drive.trim_end_matches('\\').to_lowercase());
    let mut add = |step: Step, paths: Vec<String>, size: u64, rules: Vec<(String, u64)>| {
        let paths: Vec<String> = paths.iter().map(|p| key(p)).collect();
        if step.bytes >= MIN_BYTES && paths.iter().all(|p| p.starts_with(&prefix)) {
            out.push(Draft { step, paths, size, rules });
        }
    };
    let step = |key: String, level: Level, name: String, cost: String, path: String, bytes: u64| Step { key, level, name, cost, path, bytes, about: false, admin: false, later: false, overlaps: Vec::new(), reaches: 0 };

    // Not rules that only open a Windows page: ticking one frees nothing by itself.
    // A rule without a folder is about Windows, except the Recycle Bin, which every drive has.
    let system = prefix == format!("{}\\", crate::win::windows_dir().get(..2).unwrap_or("C:").to_lowercase());
    let here = |i: &Item| !i.paths.is_empty() || system || matches!(i.action, Action::RecycleBin);
    for i in src.items.iter().filter(|i| !i.guide && !matches!(i.action, Action::Open { .. }) && here(i)) {
        let opens = matches!(i.action, Action::DiskCleanup);
        let level = if i.tier == Tier::Rebuildable && i.suggested && !i.estimate { Level::Safe } else { Level::Yours };
        let path = if i.paths.len() == 1 { i.paths[0].clone() } else { String::new() };
        let s = Step { about: i.estimate || opens, admin: i.admin, later: opens, ..step(i.id.clone(), level, i.name.clone(), i.cost.clone(), path, i.bytes) };
        add(s, i.paths.clone(), i.bytes, i.overlaps.clone());
    }
    for a in src.artifacts {
        let old = a.auto_stale && a.touched > 0 && a.touched < now - BUILD_STALE_DAYS * 86_400;
        let level = if old { Level::Rebuild } else { Level::Yours };
        let back = match a.rebuild {
            "" => String::new(),
            // "Open project in Unity", "Python regenerates automatically"
            r if r.starts_with(char::is_uppercase) => format!("{r}. "),
            r => format!("Run {r} in the project to get it back. "),
        };
        let cost = format!("{back}{}", a.caution).trim_end().to_string();
        add(step(format!("art:{}", a.id), level, format!("{} · {}", a.project, a.kind), cost, a.path.clone(), a.bytes), vec![a.path.clone()], a.bytes, vec![]);
    }
    for x in src.online {
        let s = step(format!("online:{}", x.id), Level::Smaller, format!("{} · keep in OneDrive only", x.name), "Files download again when you open them, so they need the internet. Windows frees the space a little later.".into(), x.path.clone(), x.bytes);
        add(Step { about: true, ..s }, vec![x.path.clone()], x.bytes, vec![]);
    }
    for x in src.compress {
        let s = step(format!("compress:{}", x.id), Level::Smaller, format!("{} · compress", x.name), "Files stay where they are and open as before. Opening them takes a little more work.".into(), x.path.clone(), x.bytes);
        add(Step { about: true, ..s }, vec![x.path.clone()], x.size, vec![]);
    }
    let has_bin = crate::win::has_recycle_bin(drive);
    let bin = if has_bin {
        "Goes to the Recycle Bin. The space comes back when you empty it."
    } else {
        "Deleted for good: this drive has no Recycle Bin."
    };
    for f in src.installers {
        add(Step { later: has_bin, ..step(format!("file:{}", f.id), Level::Yours, f.name.clone(), format!("An installer you may need again. {bin}"), f.path.clone(), f.bytes) }, vec![f.path.clone()], f.bytes, vec![]);
    }
    for f in src.archives {
        add(Step { later: has_bin, ..step(format!("file:{}", f.id), Level::Yours, f.name.clone(), format!("Looks unpacked beside itself, in {}. Check before removing it. {bin}", f.folder_name), f.path.clone(), f.bytes) }, vec![f.path.clone()], f.bytes, vec![]);
    }

    out.sort_by(|a, b| a.step.level.cmp(&b.step.level).then(b.step.bytes.cmp(&a.step.bytes)));
    share(&mut out);
    let mut total = 0u64;
    for d in out.iter_mut().filter(|d| d.step.level != Level::Yours) {
        total += adds(&d.step, |_| true);
        d.step.reaches = total;
    }
    out.into_iter().map(|d| d.step).collect()
}

/// What `s` frees on top of the entries for which `picked` is true.
pub fn adds(s: &Step, picked: impl Fn(&str) -> bool) -> u64 {
    s.overlaps.iter().filter(|(k, _)| picked(k)).fold(s.bytes, |b, (_, o)| b.saturating_sub(*o))
}

/// Records on each entry what it shares with the ones before it.
fn share(d: &mut [Draft]) {
    for i in 1..d.len() {
        let (before, rest) = d.split_at_mut(i);
        let me = &mut rest[0];
        for b in before.iter() {
            // Two rules: the cleanup scan measured what the narrower one takes from the wider.
            let measured = me.rules.iter().find(|(k, _)| *k == b.step.key).or_else(|| b.rules.iter().find(|(k, _)| *k == me.step.key));
            let o = if let Some(&(_, o)) = measured {
                o
            } else if me.paths.is_empty() || b.paths.is_empty() {
                0
            } else if me.paths.iter().all(|p| b.paths.iter().any(|q| within(p, q))) {
                // Inside something picked earlier. A rule may leave newer files in its folder, so
                // some of this can still be there; counting none of it never promises too much.
                me.step.bytes
            } else if b.paths.iter().any(|q| me.paths.iter().any(|p| within(q, p))) {
                // Holds something picked earlier: its share of what this one would free.
                scale(b.size, me.step.bytes, me.size)
            } else {
                0
            };
            let o = o.min(me.step.bytes);
            if o > 0 {
                me.step.overlaps.push((b.step.key.clone(), o));
            }
        }
    }
}

/// `part` of `whole`, applied to `bytes`, rounded up.
fn scale(part: u64, bytes: u64, whole: u64) -> u64 {
    if whole == 0 {
        return bytes;
    }
    (part as u128 * bytes as u128).div_ceil(whole as u128).min(bytes as u128) as u64
}

/// [`steps`] with every list taken from `tree`, a scan made just now. Without one there are only
/// rules. `installed` are the names of installed programs, to recognise their installers.
pub fn gather(drive: &str, tree: Option<&Tree>, items: &[Item], installed: &[String], now: i64) -> Vec<Step> {
    // The rule empties every drive's Recycle Bin and says how much that is; this plan is for one.
    let mut items = items.to_vec();
    for i in items.iter_mut().filter(|i| matches!(i.action, Action::RecycleBin)) {
        (i.bytes, i.files) = cleanup::recycle_bin_size_on(Some(drive));
    }
    let items = &items[..];
    let Some(t) = tree else { return steps(drive, &Sources { items, ..Default::default() }, now) };
    let (installers, archives) = analyze::waste(t, installed, now);
    let src = Sources {
        items,
        artifacts: &cleanup::project_artifacts(t),
        compress: &cleanup::compress_candidates(t, now),
        online: &cleanup::onedrive_candidates(t, now),
        installers: &installers,
        archives: &archives,
    };
    steps(drive, &src, now)
}

/// The entries that reach `goal` bytes, least regret first, or every one the planner may pick
/// when they don't. Entries that add nothing are left out.
pub fn pick(steps: &[Step], goal: u64) -> Vec<&Step> {
    let mut have = 0;
    let mut out = Vec::new();
    for s in steps.iter().filter(|s| s.level != Level::Yours) {
        if have >= goal {
            break;
        }
        if s.reaches > have {
            out.push(s);
        }
        have = s.reaches;
    }
    out
}

/// What `picked` frees together.
pub fn total(picked: &[&Step]) -> u64 {
    picked.iter().map(|s| adds(s, |k| picked.iter().any(|p| p.key == k))).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;
    const NOW: i64 = 2_000_000_000;

    #[test]
    fn a_plan_leaves_out_what_belongs_to_another_drive_or_frees_nothing_yet() {
        let win = crate::win::windows_dir()[..2].to_string();
        let other = if win.eq_ignore_ascii_case("Q:") { "R:" } else { "Q:" };
        let pathless = |id: &str, action| Item { paths: vec![], action, ..rule(id, GB, "", Tier::Setting, false) };
        let old = Item { action: Action::DiskCleanup, ..rule("windows-old", GB, &format!("{win}\\Windows.old"), Tier::Permanent, false) };
        let items = [pathless("reserved-storage", Action::ReservedStorage), pathless("recycle", Action::RecycleBin), old];
        let ids = |d: &str| steps(d, &Sources { items: &items, ..Default::default() }, NOW).into_iter().map(|s| (s.key, s.later)).collect::<Vec<_>>();
        assert_eq!(ids(other), [("recycle".to_string(), false)]);
        assert_eq!(ids(&win), [("reserved-storage".to_string(), false), ("recycle".to_string(), false), ("windows-old".to_string(), true)]);
    }

    fn rule(id: &str, bytes: u64, path: &str, tier: Tier, suggested: bool) -> Item {
        Item {
            id: id.into(),
            pack: "dev",
            name: id.into(),
            what: String::new(),
            cost: String::new(),
            how: String::new(),
            tier,
            admin: false,
            paths: vec![path.into()],
            bytes,
            files: 1,
            suggested,
            details: vec![],
            estimate: false,
            guide: false,
            steps: vec![],
            overlaps: vec![],
            action: Action::Contents { older_than_hours: 0 },
        }
    }

    fn art(id: u32, bytes: u64, path: &str, days: i64) -> Artifact {
        Artifact { id, kind: "node_modules", project: "p".into(), project_path: String::new(), path: path.into(), bytes, files: 1, touched: NOW - days * 86_400, git: true, rebuild: "npm install", caution: "", auto_stale: true }
    }

    fn sug(kind: &'static str, id: u32, bytes: u64, size: u64, path: &str) -> Suggestion {
        Suggestion { kind, id, name: "s".into(), path: path.into(), bytes, size, files: 1, compress_files: 1, touched: 0, note: String::new() }
    }

    fn keys(s: &[&Step]) -> Vec<String> {
        s.iter().map(|s| s.key.clone()).collect()
    }

    #[test]
    fn least_regret_first_and_only_as_much_as_asked() {
        let items = [rule("npm", 2 * GB, "C:\\npm", Tier::Rebuildable, true), rule("uv", 5 * GB, "C:\\uv", Tier::Rebuildable, true)];
        let arts = [art(1, 9 * GB, "C:\\p\\node_modules", 200), art(2, 4 * GB, "C:\\q\\node_modules", 100)];
        let comp = [sug("compress", 7, 3 * GB, 10 * GB, "C:\\Games\\Old")];
        let s = steps("C:", &Sources { items: &items, artifacts: &arts, compress: &comp, ..Default::default() }, NOW);
        assert_eq!(keys(&pick(&s, GB)), ["uv"]);
        assert_eq!(keys(&pick(&s, 6 * GB)), ["uv", "npm"], "caches before build folders, though one build folder is bigger");
        assert_eq!(keys(&pick(&s, 7 * GB)), ["uv", "npm"], "exactly enough is enough");
        assert_eq!(keys(&pick(&s, 7 * GB + 1)), ["uv", "npm", "art:1"]);
        let all = pick(&s, u64::MAX);
        assert_eq!(keys(&all), ["uv", "npm", "art:1", "art:2", "compress:7"]);
        assert_eq!(total(&all), 23 * GB);
        assert!(pick(&s, 0).is_empty());
    }

    #[test]
    fn what_only_the_user_can_judge_is_never_picked() {
        let mut guide = rule("virtual-disks", 90 * GB, "C:\\ext4.vhdx", Tier::Guide, false);
        guide.guide = true;
        let mut page = rule("page-file", 16 * GB, "C:\\pagefile.sys", Tier::Setting, false);
        page.action = Action::Open { tool: "x.exe", note: "" };
        let mut usual = rule("reserved", 7 * GB, "C:\\r", Tier::Rebuildable, true);
        usual.estimate = true;
        let items = [
            guide,
            page,
            usual,
            rule("ollama", 30 * GB, "C:\\ollama", Tier::Redownload, true),
            rule("pnpm", 8 * GB, "C:\\pnpm", Tier::Rebuildable, false),
            Item { paths: vec![], ..rule("recycle", 6 * GB, "", Tier::Permanent, false) },
        ];
        let arts = [art(1, 5 * GB, "C:\\new\\node_modules", 3), Artifact { auto_stale: false, ..art(2, 5 * GB, "C:\\unity\\Library", 900) }, art(3, 5 * GB, "C:\\odd\\node_modules", 0)];
        let s = steps("C:", &Sources { items: &items, artifacts: &arts, ..Default::default() }, NOW);
        assert!(pick(&s, u64::MAX).is_empty());
        assert!(s.iter().all(|s| s.level == Level::Yours && s.reaches == 0));
        assert!(!s.iter().any(|s| ["virtual-disks", "page-file"].contains(&s.key.as_str())), "nothing the plan can't do itself");
        assert_eq!(s.len(), 7);
    }

    #[test]
    fn nothing_is_counted_twice() {
        // A build folder in a folder that a rule empties adds nothing on top of it.
        let items = [rule("temp", 6 * GB, "C:\\Temp", Tier::Rebuildable, true)];
        let arts = [art(1, 2 * GB, "c:\\temp\\x\\node_modules", 200), art(2, 2 * GB, "C:\\Temperature\\node_modules", 200)];
        let s = steps("C:", &Sources { items: &items, artifacts: &arts, ..Default::default() }, NOW);
        assert_eq!(keys(&pick(&s, u64::MAX)), ["temp", "art:2"], "a name that only starts the same isn't inside");
        assert_eq!(total(&pick(&s, u64::MAX)), 8 * GB);
        // Alone it still shows everything it removes.
        let one = s.iter().find(|s| s.key == "art:1").unwrap();
        assert_eq!((one.bytes, adds(one, |_| false), adds(one, |_| true)), (2 * GB, 2 * GB, 0));

        // Compressing a folder saves less once a build folder in it is gone.
        let arts = [art(1, 4 * GB, "C:\\old\\web\\node_modules", 400)];
        let comp = [sug("compress", 9, 5 * GB, 10 * GB, "C:\\old")];
        let s = steps("C:", &Sources { artifacts: &arts, compress: &comp, ..Default::default() }, NOW);
        assert_eq!(total(&pick(&s, u64::MAX)), 4 * GB + 3 * GB);
    }

    #[test]
    fn overlapping_rules_use_the_measured_overlap() {
        // The wide rule can come before or after the narrow one it contains.
        for (wide, narrow) in [(9 * GB, 2 * GB), (3 * GB, 2 * GB)] {
            let mut w = rule("temp", wide, "C:\\Temp", Tier::Rebuildable, true);
            w.overlaps = vec![("winget".into(), narrow)];
            let items = [rule("winget", narrow, "C:\\Temp\\WinGet", Tier::Rebuildable, true), w];
            let s = steps("C:", &Sources { items: &items, ..Default::default() }, NOW);
            assert_eq!(total(&pick(&s, u64::MAX)), wide);
        }
    }

    #[test]
    fn only_the_drive_asked_about() {
        let mut both = rule("both", 4 * GB, "C:\\a", Tier::Rebuildable, true);
        both.paths.push("D:\\a".into());
        let items = [rule("c", 4 * GB, "c:\\a", Tier::Rebuildable, true), rule("d", 4 * GB, "D:\\a", Tier::Rebuildable, true), both, rule("tiny", 1 << 20, "C:\\t", Tier::Rebuildable, true)];
        let src = Sources { items: &items, ..Default::default() };
        assert_eq!(keys(&pick(&steps("C:", &src, NOW), u64::MAX)), ["c"]);
        assert_eq!(keys(&pick(&steps("d:\\", &src, NOW), u64::MAX)), ["d"]);
    }
}
