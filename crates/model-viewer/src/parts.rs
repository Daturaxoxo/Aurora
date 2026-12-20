use std::collections::HashSet;

type Counts = Vec<i64>;

/// Basically, if possible, splits `outfits` into all possible combinations of one or more
/// independent options (for example, cloak on/off and 3 different jackets), such that each
/// option varies the number of triangles for a particular material, regardless of the other options.
///
/// May God bless this code with his holyness @daturas
pub(crate) fn split(outfits: &[Counts], base: usize) -> Option<(Vec<usize>, Vec<usize>)> {
    let origin = outfits.get(base)?;
    let known: HashSet<&Counts> = outfits.iter().collect();
    if known.len() != outfits.len() || outfits.iter().any(|o| o.len() != origin.len()) {
        return None;
    }
    let add = |a: &Counts, b: &Counts| -> Counts { a.iter().zip(b).map(|(a, b)| a + b).collect() };

    let mut changes: Vec<(usize, i64, Counts)> = outfits
        .iter()
        .filter(|o| *o != origin)
        .map(|o| {
            let change: Counts = o.iter().zip(origin).map(|(a, b)| a - b).collect();
            let shared = outfits
                .iter()
                .filter(|o| known.contains(&add(o, &change)))
                .count();
            let size = change.iter().map(|c| c.abs()).sum();
            (shared, size, change)
        })
        .collect();
    changes.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));

    let none = vec![0; origin.len()];
    let mut choices: Vec<Vec<Counts>> = Vec::new();
    let mut combined = HashSet::from([none.clone()]);
    for (_, _, change) in changes {
        if combined.contains(&change) {
            continue;
        }
        let excludes = |options: &Vec<Counts>| {
            options
                .iter()
                .skip(1)
                .all(|o| !known.contains(&add(&add(origin, o), &change)))
        };
        match choices.iter_mut().find(|c| excludes(c)) {
            Some(choice) => choice.push(change),
            None => choices.push(vec![none.clone(), change]),
        }
        combined = combinations(&choices, &none).into_iter().collect();
    }

    let order: Option<Vec<usize>> = combinations(&choices, origin)
        .iter()
        .map(|c| outfits.iter().position(|o| o == c))
        .collect();
    let order = order?;
    let unique: HashSet<usize> = order.iter().copied().collect();
    (choices.len() > 1 && order.len() == outfits.len() && unique.len() == order.len())
        .then(|| (choices.iter().map(Vec::len).collect(), order))
}

fn combinations(choices: &[Vec<Counts>], start: &Counts) -> Vec<Counts> {
    choices.iter().fold(vec![start.clone()], |all, options| {
        all.iter()
            .flat_map(|sum| {
                options
                    .iter()
                    .map(move |o| sum.iter().zip(o).map(|(a, b)| a + b).collect())
            })
            .collect()
    })
}
