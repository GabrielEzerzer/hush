//! Projects ordered by the last use of any secret, with never-used projects last.

use std::cmp::Reverse;
use std::collections::BTreeMap;

pub fn arrange<'a>(projects: &'a [String], usage: &BTreeMap<String, u64>) -> (Vec<&'a str>, Vec<&'a str>) {
    let mut last = BTreeMap::new();
    for (key, &time) in usage {
        if let Some((project, _)) = key.split_once('/') {
            let latest = last.entry(project).or_insert(time);
            *latest = time.max(*latest);
        }
    }
    let mut ordered: Vec<_> = projects.iter().map(String::as_str).collect();
    ordered.sort_by_key(|&name| (Reverse(last.get(name)), name));
    let recent = ordered
        .iter()
        .take(3)
        .take_while(|&&name| last.contains_key(name))
        .count();
    let earlier = ordered.split_off(recent);
    (ordered, earlier)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_three_used_projects_get_tiles() {
        let names = ["idle", "a", "b", "c", "d"].map(String::from);
        let mut usage = BTreeMap::from([("c/dev/X".into(), 1), ("removed/dev/X".into(), 99)]);
        let (recent, earlier) = arrange(&names, &usage);
        assert_eq!(recent, ["c"]);
        assert_eq!(earlier, ["a", "b", "d", "idle"]);

        usage.extend(
            [("a/dev/X", 3), ("b/dev/Y", 3), ("d/dev/X", 2), ("c/test/Y", 4)].map(|(key, time)| (key.to_owned(), time)),
        );
        let (recent, earlier) = arrange(&names, &usage);
        assert_eq!(recent, ["c", "a", "b"]);
        assert_eq!(earlier, ["d", "idle"]);
        assert!(arrange(&names, &BTreeMap::new()).0.is_empty());
    }
}
