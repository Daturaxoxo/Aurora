use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::blueprint::{Code, Expr};
use crate::vfs::normalize_path;

const MESH_CALLS: [&str; 3] = [
    "SetSkinnedAssetAndUpdate",
    "SetSkeletalMesh",
    "SetSkeletalMeshAsset",
];

const MAX_OPTIONS: usize = 64;

type State = Vec<(String, usize)>;
type Block<'a> = &'a [(usize, Expr)];

#[derive(Debug, Clone)]
pub(crate) struct Choice {
    pub name: String,
    pub options: Vec<State>,
    pub default: usize,
}

#[derive(Debug, Clone)]
struct MeshPick {
    steps: Vec<Expr>,
    mesh: Expr,
}

#[derive(Debug, Clone)]
pub(crate) struct MeshMenu {
    picks: Vec<MeshPick>,
    inputs: State,
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Number(usize),
    Text(String),
}

impl MeshMenu {
    pub(crate) fn read(
        functions: &[Code],
        defaults: &HashMap<String, usize>,
        buttons: &HashMap<usize, String>,
    ) -> Option<Self> {
        let blocks: Vec<Block> = functions.iter().flat_map(blocks).collect();
        let mut picks = Vec::new();
        let mut inputs: Vec<&str> = Vec::new();
        for block in &blocks {
            for (at, (_, statement)) in block.iter().enumerate() {
                let Some((_, name, [mesh, ..])) = statement.method() else {
                    continue;
                };

                if !MESH_CALLS.contains(&name) {
                    continue;
                }

                let (steps, needed) = steps_of(&block[..at], mesh);
                if needed.is_empty() {
                    continue;
                }

                inputs.extend(needed);
                picks.push(MeshPick {
                    steps,
                    mesh: mesh.clone(),
                });
            }
        }

        let mut state = State::new();
        for name in inputs {
            if !state.iter().any(|(known, _)| known == name) {
                let default = defaults.get(name).copied().unwrap_or(0);
                state.push((name.to_string(), default));
            }
        }

        let choices = find_choices(&blocks, &state, buttons);
        (!choices.is_empty()).then_some(Self {
            picks,
            inputs: state,
            choices,
        })
    }

    pub(crate) fn defaults(&self) -> Vec<usize> {
        self.choices.iter().map(|c| c.default).collect()
    }

    pub(crate) fn meshes(&self, chosen: &[usize]) -> Vec<String> {
        let picked = self.choices.iter().zip(chosen);
        let picked = picked.filter_map(|(choice, &option)| choice.options.get(option));
        let state: HashMap<&str, Value> = self
            .inputs
            .iter()
            .chain(picked.flatten())
            .map(|(name, value)| (name.as_str(), Value::Number(*value)))
            .collect();

        let mut meshes: Vec<String> = Vec::new();
        for pick in &self.picks {
            let mut values = state.clone();
            for step in &pick.steps {
                if let Expr::Assign(target, value) = step
                    && let Expr::Var(target) = &**target
                {
                    match evaluate(value, &values) {
                        Some(value) => values.insert(target, value),
                        None => values.remove(target.as_str()),
                    };
                }
            }
            if let Some(Value::Text(path)) = evaluate(&pick.mesh, &values)
                && path.starts_with('/')
            {
                let path = normalize_path(&path);
                if !meshes.contains(&path) {
                    meshes.push(path);
                }
            }
        }

        meshes
    }
}

fn blocks(code: &Code) -> Vec<Block<'_>> {
    code.split(|(_, e)| matches!(e, Expr::PopFlow(None) | Expr::Jump(_) | Expr::Return))
        .collect()
}

fn steps_of<'a>(block: Block<'a>, mesh: &'a Expr) -> (Vec<Expr>, Vec<&'a str>) {
    let mut needed: Vec<&str> = Vec::new();
    let need = |needed: &mut Vec<&'a str>, e: &'a Expr| {
        e.visit(&mut |e| {
            if let Expr::Var(name) = e
                && !needed.contains(&name.as_str())
            {
                needed.push(name);
            }
        });
    };
    need(&mut needed, mesh);

    let mut steps = Vec::new();
    for (_, statement) in block.iter().rev() {
        if let Expr::Assign(target, value) = statement
            && let Expr::Var(target) = &**target
            && let Some(at) = needed.iter().position(|n| n == target)
        {
            needed.remove(at);
            need(&mut needed, value);
            steps.push(statement.clone());
        }
    }

    steps.reverse();
    (steps, needed)
}

fn find_choices(blocks: &[Block], inputs: &State, buttons: &HashMap<usize, String>) -> Vec<Choice> {
    let start: HashMap<&str, usize> = inputs.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    let mut cycles: Vec<(Vec<State>, Option<&String>)> = Vec::new();
    let mut groups: Vec<Vec<State>> = Vec::new();

    for block in blocks {
        let button = block.first().and_then(|(offset, _)| buttons.get(offset));
        let ends = block
            .iter()
            .enumerate()
            .filter(|(_, (_, e))| matches!(e, Expr::Branch(..) | Expr::PopFlow(_)))
            .map(|(at, _)| at)
            .chain([block.len()]);
        let mut from = 0;
        for end in ends {
            let segment = from..end;
            from = end;
            let Some(first) = press(block, &segment, &start) else {
                continue;
            };

            let initial: State = first
                .iter()
                .map(|(name, _)| (name.clone(), start[name.as_str()]))
                .collect();
            let mut states = vec![initial, first];
            while states.len() <= MAX_OPTIONS {
                let mut now = start.clone();
                let last = &states[states.len() - 1];
                now.extend(last.iter().map(|(name, value)| (name.as_str(), *value)));
                match press(block, &segment, &now) {
                    Some(next) if !states.contains(&next) => states.push(next),
                    Some(next) if next != states[states.len() - 1] => {
                        if states[0] != states[1] {
                            cycles.push((states, button));
                        }
                        break;
                    }
                    _ => {
                        add_state(&mut groups, states.swap_remove(1));
                        break;
                    }
                }
            }
        }
    }
    groups.sort_by_key(|group| group[0].len());

    let mut used: HashSet<String> = HashSet::new();
    let mut choices = Vec::new();
    for (options, button) in cycles {
        if options[0].iter().all(|(name, _)| !used.contains(name)) {
            used.extend(options[0].iter().map(|(name, _)| name.clone()));
            let name = button.cloned().unwrap_or_else(|| choice_name(&options[0]));
            choices.push(Choice {
                name,
                options,
                default: 0,
            });
        }
    }

    for mut options in groups {
        let default: State = options[0]
            .iter()
            .map(|(name, _)| (name.clone(), start[name.as_str()]))
            .collect();
        if !options.contains(&default) {
            options.insert(0, default.clone());
        }
        if options.len() < 2 || options[0].iter().any(|(name, _)| used.contains(name)) {
            continue;
        }
        used.extend(options[0].iter().map(|(name, _)| name.clone()));
        choices.push(Choice {
            name: choice_name(&options[0]),
            default: options.iter().position(|o| *o == default).unwrap_or(0),
            options,
        });
    }

    choices.sort_by_key(|choice| {
        let used = |input: &String| choice.options[0].iter().any(|(name, _)| name == input);
        inputs.iter().position(|(input, _)| used(input))
    });
    choices
}

fn add_state(groups: &mut Vec<Vec<State>>, state: State) {
    let same = |group: &&mut Vec<State>| {
        group[0].len() == state.len() && group[0].iter().zip(&state).all(|(a, b)| a.0 == b.0)
    };

    match groups.iter_mut().find(same) {
        Some(group) if group.contains(&state) => {}
        Some(group) => group.push(state),
        None => groups.push(vec![state]),
    }
}

fn press(block: &Block, segment: &Range<usize>, now: &HashMap<&str, usize>) -> Option<State> {
    let mut values: HashMap<&str, Value> = now
        .iter()
        .map(|(name, value)| (*name, Value::Number(*value)))
        .collect();
    let mut written = State::new();
    for (at, (_, statement)) in block[..segment.end].iter().enumerate() {
        let Expr::Assign(target, value) = statement else {
            continue;
        };
        let Expr::Var(target) = &**target else {
            continue;
        };

        let value = evaluate(value, &values);
        if now.contains_key(target.as_str()) {
            if !segment.contains(&at) {
                continue;
            }

            let Some(Value::Number(value)) = value else {
                return None;
            };

            written.retain(|(name, _)| name != target);
            written.push((target.clone(), value));
        }
        match value {
            Some(value) => values.insert(target, value),
            None => values.remove(target.as_str()),
        };
    }

    written.sort();
    (!written.is_empty()).then_some(written)
}

fn choice_name(state: &State) -> String {
    let first = state[0].0.as_str();
    let shared = state.iter().fold(first.len(), |length, (name, _)| {
        let same = first.bytes().zip(name.bytes()).take_while(|(a, b)| a == b);
        length.min(same.count())
    });
    let name = first.get(..shared).unwrap_or(first).trim_end_matches('_');
    let name = match name.strip_prefix('b') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_uppercase()) => rest,
        _ => name,
    };

    if name.is_empty() { first } else { name }.to_string()
}

fn evaluate(expr: &Expr, values: &HashMap<&str, Value>) -> Option<Value> {
    use Value::{Number, Text};

    match expr {
        Expr::Int(n) => return Some(Number(*n)),
        Expr::Bool(b) => return Some(Number((*b).into())),
        Expr::Text(text) => return Some(Text(text.clone())),
        Expr::Object(path) => return path.clone().map(Text),
        Expr::Var(name) => return values.get(name.as_str()).cloned(),
        _ => {}
    }
    let (name, args) = expr.call()?;
    let args: Vec<Option<Value>> = args.iter().map(|a| evaluate(a, values)).collect();
    Some(match (name, args.as_slice()) {
        (
            "Conv_BoolToInt"
            | "Conv_ByteToInt"
            | "Conv_IntToByte"
            | "Conv_StringToName"
            | "Conv_NameToString"
            | "MakeSoftObjectPath"
            | "Conv_SoftObjPathToSoftObjRef"
            | "LoadAsset_Blocking",
            [Some(value), ..],
        ) => value.clone(),
        ("Conv_IntToString" | "Conv_ByteToString", [Some(Number(n))]) => Text(n.to_string()),
        ("Not_PreBool", [Some(Number(a))]) => Number((*a == 0).into()),
        ("BooleanAND", [Some(Number(a)), Some(Number(b))]) => Number((*a != 0 && *b != 0).into()),
        ("BooleanOR", [Some(Number(a)), Some(Number(b))]) => Number((*a != 0 || *b != 0).into()),
        ("BooleanXOR", [Some(Number(a)), Some(Number(b))]) => {
            Number(((*a != 0) != (*b != 0)).into())
        }
        ("EqualEqual_IntInt" | "EqualEqual_ByteByte", [Some(a), Some(b)]) => {
            Number((a == b).into())
        }
        ("Add_IntInt", [Some(Number(a)), Some(Number(b))]) => Number(a.checked_add(*b)?),
        ("Subtract_IntInt", [Some(Number(a)), Some(Number(b))]) => Number(a.checked_sub(*b)?),
        ("Multiply_IntInt", [Some(Number(a)), Some(Number(b))]) => Number(a.checked_mul(*b)?),
        ("Percent_IntInt", [Some(Number(a)), Some(Number(b))]) => Number(a.checked_rem(*b)?),
        ("Concat_StrStr", [Some(Text(a)), Some(Text(b))]) => Text(format!("{a}{b}")),
        ("GetSubstring", [Some(Text(text)), Some(Number(start)), Some(Number(length))]) => {
            Text(text.chars().skip(*start).take(*length).collect())
        }
        ("SelectString" | "SelectInt" | "SelectObject", [a, b, Some(Number(pick_first))]) => {
            if *pick_first != 0 { a } else { b }.clone()?
        }
        _ => return None,
    })
}
