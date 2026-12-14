//! Search ranking for the window: a prefix of the name first, then a prefix of a word (split on `_`, `-` and `.`),
//! then any substring, ignoring ASCII case. Projects come before secrets of the same rank.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Prefix,
    WordPrefix,
    Substring,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Project(String),
    Secret { project: String, name: String },
}

impl Hit {
    pub fn name(&self) -> &str {
        match self {
            Hit::Project(name) | Hit::Secret { name, .. } => name,
        }
    }
}

pub fn rank(name: &str, query: &str) -> Option<Rank> {
    if query.is_empty() {
        return None;
    }
    let nb = name.as_bytes();
    let qb = query.as_bytes();
    if qb.len() > nb.len() {
        return None;
    }
    if nb[..qb.len()].eq_ignore_ascii_case(qb) {
        return Some(Rank::Prefix);
    }
    let mut substring = false;
    for i in 1..=nb.len() - qb.len() {
        if nb[i..i + qb.len()].eq_ignore_ascii_case(qb) {
            if matches!(nb[i - 1], b'_' | b'-' | b'.') {
                return Some(Rank::WordPrefix);
            }
            substring = true;
        }
    }
    substring.then_some(Rank::Substring)
}

fn cmp_ascii_ci(a: &str, b: &str) -> std::cmp::Ordering {
    let ab = a.as_bytes().iter().map(u8::to_ascii_lowercase);
    let bb = b.as_bytes().iter().map(u8::to_ascii_lowercase);
    ab.cmp(bb)
}

pub fn search(query: &str, projects: &[String], secrets: &[(String, String)]) -> Vec<Hit> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut ranked: Vec<(Rank, Hit)> = projects
        .iter()
        .filter_map(|p| Some((rank(p, query)?, Hit::Project(p.clone()))))
        .chain(secrets.iter().filter_map(|(project, name)| {
            Some((
                rank(name, query)?,
                Hit::Secret {
                    project: project.clone(),
                    name: name.clone(),
                },
            ))
        }))
        .collect();
    ranked.sort_by(|(ra, ha), (rb, hb)| {
        fn proj(hit: &Hit) -> &str {
            match hit {
                Hit::Project(p) | Hit::Secret { project: p, .. } => p.as_str(),
            }
        }
        ra.cmp(rb)
            .then_with(|| matches!(ha, Hit::Secret { .. }).cmp(&matches!(hb, Hit::Secret { .. })))
            .then_with(|| cmp_ascii_ci(ha.name(), hb.name()))
            .then_with(|| proj(ha).cmp(proj(hb)))
    });
    ranked.into_iter().map(|(_, hit)| hit).collect()
}

pub fn completion<'a>(query: &str, name: &'a str) -> Option<&'a str> {
    let rest = name.get(query.len()..)?;
    let typed = &name[..query.len()];
    (!query.is_empty() && !rest.is_empty() && typed.eq_ignore_ascii_case(query)).then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(Hit::name).collect()
    }

    #[test]
    fn a_name_prefix_beats_a_word_prefix_which_beats_a_substring() {
        assert_eq!(rank("ORCHID_PASSWORD", "orc"), Some(Rank::Prefix));
        assert_eq!(rank("ORCHID_PASSWORD", "pass"), Some(Rank::WordPrefix));
        assert_eq!(rank("demo-desk", "DESK"), Some(Rank::WordPrefix));
        assert_eq!(rank("api.v2", "v2"), Some(Rank::WordPrefix));
        assert_eq!(rank("ORCHID_PASSWORD", "word"), Some(Rank::Substring));
        assert_eq!(rank("ORCHID_PASSWORD", "id_pa"), Some(Rank::Substring));
        assert_eq!(rank("ORCHID_PASSWORD", "x"), None);
        assert_eq!(rank("anything", ""), None);
        assert_eq!(rank("café", "É"), None);
    }

    #[test]
    fn results_are_ordered_by_rank_then_projects_first_then_name() {
        let projects = vec!["orbit-watch".to_owned(), "playground".to_owned(), "vendor".to_owned()];
        let secrets = vec![
            ("playground".to_owned(), "ORCHID_PASSWORD".to_owned()),
            ("orbit-watch".to_owned(), "SENTRY_ORG".to_owned()),
            ("personal".to_owned(), "WORK_TOKEN".to_owned()),
        ];
        let hits = search("or", &projects, &secrets);
        assert_eq!(
            names(&hits),
            ["orbit-watch", "ORCHID_PASSWORD", "SENTRY_ORG", "vendor", "WORK_TOKEN"]
        );
        assert_eq!(
            hits[1],
            Hit::Secret {
                project: "playground".into(),
                name: "ORCHID_PASSWORD".into()
            }
        );
        assert!(search("", &projects, &secrets).is_empty());
        assert!(search("zz", &projects, &secrets).is_empty());
    }

    #[test]
    fn completion_offers_the_rest_of_a_prefix_match_in_the_name_case() {
        assert_eq!(completion("or", "orbit-watch"), Some("bit-watch"));
        assert_eq!(completion("or", "ORCHID_PASSWORD"), Some("CHID_PASSWORD"));
        assert_eq!(completion("orbit-watch", "orbit-watch"), None);
        assert_eq!(completion("", "orbit-watch"), None);
        assert_eq!(completion("watch", "orbit-watch"), None);
        assert_eq!(completion("orbit-watch-2", "orbit-watch"), None);
        assert_eq!(completion("É", "ébc"), None);
    }
}
