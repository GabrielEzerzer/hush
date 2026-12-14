//! The home view's grouping of projects by the most recent use of any of their secrets, in local time. Times are
//! Unix seconds; `offset` is the local UTC offset in seconds, and weeks start on Monday.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Today,
    Yesterday,
    ThisWeek,
    ThisMonth,
    Older,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Today => "Today",
            Group::Yesterday => "Yesterday",
            Group::ThisWeek => "Earlier this week",
            Group::ThisMonth => "Earlier this month",
            Group::Older => "Older",
        }
    }
}

const DAY: i64 = 86_400;

pub fn group(now: i64, used: Option<i64>, offset: i64) -> Group {
    let Some(used) = used else {
        return Group::Older;
    };
    let today = (now + offset).div_euclid(DAY);
    let day = (used + offset).div_euclid(DAY);
    let week_start = today - (today + 3).rem_euclid(7);
    let month_start = today - (day_of_month(today) - 1);
    if day >= today {
        Group::Today
    } else if day == today - 1 {
        Group::Yesterday
    } else if day >= week_start {
        Group::ThisWeek
    } else if day >= month_start {
        Group::ThisMonth
    } else {
        Group::Older
    }
}

fn day_of_month(days: i64) -> i64 {
    let z = days + 719_468;
    let doe = z - z.div_euclid(146_097) * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    doy - (153 * mp + 2) / 5 + 1
}

pub fn arrange(projects: &[String], usage: &BTreeMap<String, u64>, now: i64, offset: i64) -> Vec<(Group, Vec<String>)> {
    let mut last: BTreeMap<&str, i64> = BTreeMap::new();
    for (key, time) in usage {
        if let Some((project, _)) = key.split_once('/') {
            let time = i64::try_from(*time).unwrap_or(i64::MAX);
            last.entry(project).and_modify(|t| *t = (*t).max(time)).or_insert(time);
        }
    }
    let mut sorted: Vec<(Group, i64, &String)> = projects
        .iter()
        .map(|p| {
            let used = last.get(p.as_str()).copied();
            (group(now, used, offset), used.unwrap_or(i64::MIN), p)
        })
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(b.2)));
    let mut out: Vec<(Group, Vec<String>)> = Vec::new();
    for (g, _, p) in sorted {
        match out.last_mut() {
            Some((last, names)) if *last == g => names.push(p.clone()),
            _ => out.push((g, vec![p.clone()])),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WED_2026_12_16_NOON: i64 = 1_797_422_400;
    const HOUR: i64 = 3600;

    #[test]
    fn days_fall_into_calendar_groups() {
        let now = WED_2026_12_16_NOON;
        let at = |days: i64, hours: i64| group(now, Some(now + days * DAY + hours * HOUR), 0);
        assert_eq!(at(0, -12), Group::Today);
        assert_eq!(at(0, 5), Group::Today);
        assert_eq!(at(1, 0), Group::Today, "a clock running ahead is today");
        assert_eq!(at(0, -13), Group::Yesterday);
        assert_eq!(at(-1, -12), Group::Yesterday);
        assert_eq!(at(-2, 0), Group::ThisWeek, "Monday 14 December");
        assert_eq!(at(-3, 0), Group::ThisMonth, "Sunday 13 December");
        assert_eq!(at(-15, 0), Group::ThisMonth, "1 December");
        assert_eq!(at(-16, 0), Group::Older, "30 November");
        assert_eq!(group(now, None, 0), Group::Older);
    }

    #[test]
    fn the_local_offset_moves_midnight() {
        let now = WED_2026_12_16_NOON;
        let late_tuesday_utc = now - 13 * HOUR;
        assert_eq!(group(now, Some(late_tuesday_utc), 0), Group::Yesterday);
        assert_eq!(group(now, Some(late_tuesday_utc), 2 * HOUR), Group::Today);
        assert_eq!(group(now - 6 * HOUR, Some(now - 8 * HOUR), 0), Group::Today);
        assert_eq!(group(now - 6 * HOUR, Some(now - 8 * HOUR), -5 * HOUR), Group::Yesterday);
    }

    #[test]
    fn a_week_that_began_last_month_still_counts_as_this_week() {
        let fri_2027_01_01_noon = WED_2026_12_16_NOON + 16 * DAY;
        let mon_2026_12_28 = fri_2027_01_01_noon - 4 * DAY;
        assert_eq!(group(fri_2027_01_01_noon, Some(mon_2026_12_28), 0), Group::ThisWeek);
        assert_eq!(group(fri_2027_01_01_noon, Some(mon_2026_12_28 - DAY), 0), Group::Older);
    }

    #[test]
    fn day_of_month_matches_the_calendar() {
        assert_eq!(day_of_month(0), 1);
        assert_eq!(day_of_month(WED_2026_12_16_NOON / DAY), 16);
        assert_eq!(day_of_month(11_016), 29, "29 February 2000");
        assert_eq!(day_of_month(-1), 31, "31 December 1969");
    }

    #[test]
    fn projects_are_grouped_by_their_latest_use_and_unused_ones_are_older() {
        let now = WED_2026_12_16_NOON;
        let projects: Vec<String> = ["personal", "playground", "demo-desk", "orbit-watch", "idle", "archive"]
            .map(String::from)
            .into();
        let t = |seconds_ago: i64| u64::try_from(now - seconds_ago).unwrap();
        let usage: BTreeMap<String, u64> = [
            ("playground/dev/ORCHID_PASSWORD", t(HOUR)),
            ("playground/dev/MAIL_PASSWORD", t(40 * DAY)),
            ("demo-desk/prod/API_KEY", t(2 * HOUR)),
            ("orbit-watch/dev/TOKEN", t(DAY)),
            ("personal/dev/MAIL", t(2 * DAY)),
            ("archive/dev/OLD", t(60 * DAY)),
        ]
        .map(|(k, v)| (k.to_owned(), v))
        .into();
        let groups = arrange(&projects, &usage, now, 0);
        let shown: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(g, names)| (g.label(), names.iter().map(String::as_str).collect()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Today", vec!["playground", "demo-desk"]),
                ("Yesterday", vec!["orbit-watch"]),
                ("Earlier this week", vec!["personal"]),
                ("Older", vec!["archive", "idle"]),
            ]
        );
    }
}
