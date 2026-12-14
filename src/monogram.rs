//! Assign project symbols in name order so searches and recent activity never reshuffle them.

use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mark {
    pub shape: usize,
    pub color: usize,
}

impl Mark {
    pub fn for_name(name: &str) -> Self {
        let hash = name
            .bytes()
            .fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
        Self {
            shape: hash as usize % 6,
            color: (hash as usize >> 8) % 4,
        }
    }
}

pub fn assign(projects: &[String]) -> BTreeMap<String, Mark> {
    let mut marks: BTreeMap<_, _> = projects
        .iter()
        .map(|name| (name.clone(), Mark::for_name(name)))
        .collect();
    let mut shapes = [0; 6];
    let mut colors = [0; 4];
    for mark in marks.values_mut() {
        for (index, counts) in [(&mut mark.shape, &mut shapes[..]), (&mut mark.color, &mut colors[..])] {
            let least = counts.iter().copied().min().unwrap();
            while counts[*index] > least {
                *index = (*index + 1) % counts.len();
            }
            counts[*index] += 1;
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_are_distinct_and_independent_of_usage_order() {
        let mut names = ["atlas", "bloom", "orbit", "pocket", "studio", "tide"].map(String::from);
        let marks = assign(&names);
        names.reverse();
        assert_eq!(marks, assign(&names));
        let shapes: std::collections::BTreeSet<_> = marks.values().map(|m| m.shape).collect();
        assert_eq!(shapes.len(), 6);
    }
}
