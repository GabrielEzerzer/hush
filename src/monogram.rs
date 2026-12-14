//! Derive each project's symbol from its name so changes to other projects cannot reshuffle it.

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
    projects
        .iter()
        .map(|name| (name.clone(), Mark::for_name(name)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_symbols_survive_reordering_and_adding_a_project() {
        let mut names = ["atlas", "bloom", "orbit", "pocket", "studio"]
            .map(String::from)
            .to_vec();
        let marks = assign(&names);
        names.reverse();
        assert_eq!(marks, assign(&names));
        names.push("alpha".to_owned());
        let expanded = assign(&names);
        for (name, mark) in marks {
            assert_eq!(expanded[&name], mark, "{name}");
        }
    }
}
