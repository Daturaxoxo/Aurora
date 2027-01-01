// Bytecode layout ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/tree/master/CUE4Parse/UE4/Kismet

use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::{Result, bail};

use crate::Package;
use crate::archive::Reader;
use crate::character::{self, is_body};
use crate::menu::MeshMenu;
use crate::properties::{PropCtx, Value};
use crate::usmap::Usmap;
use crate::vfs::normalize_path;

const END_OF_SCRIPT: u8 = 0x53;
const MAX_DEPTH: usize = 128;
const SECTION_CALLS: [&str; 3] = [
    "ShowMaterialSection",
    "CreateDynamicMaterialInstance",
    "SetMaterial",
];

#[derive(Debug, Clone)]
pub(crate) enum Expr {
    Object(Option<String>),
    Text(String),
    Name(String),
    Int(usize),
    Bool(bool),
    Var(String),
    Call(String, Vec<Expr>),
    Member(Box<Expr>, Box<Expr>),
    Assign(Box<Expr>, Box<Expr>),
    Branch(usize, Box<Expr>),
    Jump(usize),
    PushFlow(usize),
    PopFlow(Option<Box<Expr>>),
    Return,
    Other,
}

impl Expr {
    fn variable(&self) -> Option<&str> {
        match self {
            Expr::Var(name) => Some(name),
            Expr::Member(_, member) => member.variable(),
            _ => None,
        }
    }

    pub(crate) fn visit<'a>(&'a self, see: &mut dyn FnMut(&'a Expr)) {
        see(self);
        match self {
            Expr::Call(_, args) => args.iter().for_each(|a| a.visit(see)),
            Expr::Member(a, b) | Expr::Assign(a, b) => {
                a.visit(see);
                b.visit(see);
            }
            Expr::Branch(_, test) | Expr::PopFlow(Some(test)) => test.visit(see),
            _ => {}
        }
    }

    fn holds(&self, values: &HashMap<&str, Option<usize>>) -> bool {
        match self {
            Expr::Var(name) if !values.contains_key(name.as_str()) => true,
            _ => self.constant(values) != Some(0),
        }
    }

    fn constant(&self, values: &HashMap<&str, Option<usize>>) -> Option<usize> {
        match self {
            Expr::Int(value) => return Some(*value),
            Expr::Bool(value) => return Some((*value).into()),
            Expr::Var(name) => return values.get(name.as_str()).copied().unwrap_or(Some(0)),
            _ => {}
        }
        let (name, args) = self.call()?;
        let args: Vec<Option<usize>> = args.iter().map(|a| a.constant(values)).collect();
        match (name, args.as_slice()) {
            ("EqualEqual_ObjectObject", _) => Some(0),
            ("Not_PreBool", [Some(a)]) => Some((*a == 0).into()),
            ("BooleanAND", [Some(0), _] | [_, Some(0)]) => Some(0),
            ("BooleanAND", [Some(_), Some(_)]) => Some(1),
            ("BooleanOR", [Some(0), Some(0)]) => Some(0),
            ("BooleanOR", [Some(1), _] | [_, Some(1)]) => Some(1),
            (
                "EqualEqual_IntInt" | "EqualEqual_ByteByte" | "EqualEqual_BoolBool",
                [Some(a), Some(b)],
            ) => Some((a == b).into()),
            ("NotEqual_IntInt" | "NotEqual_ByteByte" | "NotEqual_BoolBool", [Some(a), Some(b)]) => {
                Some((a != b).into())
            }
            _ => None,
        }
    }

    pub(crate) fn call(&self) -> Option<(&str, &[Expr])> {
        match self {
            Expr::Call(name, args) => Some((name, args)),
            Expr::Member(_, member) => member.call(),
            _ => None,
        }
    }

    pub(crate) fn method(&self) -> Option<(&Expr, &str, &[Expr])> {
        let Expr::Member(object, member) = self else {
            return None;
        };
        let (name, args) = member.call()?;
        Some((object, name, args))
    }

    fn path(&self, variables: &HashMap<String, String>) -> Option<String> {
        match self {
            Expr::Object(path) => path.as_deref().map(normalize_path),
            Expr::Text(text) if text.starts_with('/') && !text.ends_with('/') => {
                Some(normalize_path(text))
            }
            Expr::Var(name) => variables.get(name).cloned(),
            _ => self.call()?.1.iter().find_map(|a| a.path(variables)),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MaterialOverride {
    pub material: Option<String>,
    pub textures: HashMap<String, String>,
    pub hidden: bool,
}

pub(crate) type SlotOverrides = HashMap<usize, MaterialOverride>;
pub(crate) type Code = Vec<(usize, Expr)>;
type Looks = Vec<(String, SlotOverrides)>;

#[derive(Debug, Clone, Default)]
pub(crate) struct ScriptedOutfit {
    pub body: String,
    pub components: HashMap<&'static str, String>,
    pub hidden: Vec<&'static str>,
    overrides: HashMap<String, SlotOverrides>,
}

impl ScriptedOutfit {
    pub(crate) fn overrides(&self, mesh: &str) -> Option<&SlotOverrides> {
        self.overrides.get(&mesh.to_ascii_lowercase())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Toggle {
    pub name: String,
    pub values: Vec<usize>,
    pub default: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Wardrobe {
    functions: Vec<Code>,
    pub toggles: Vec<Toggle>,
}

impl Wardrobe {
    fn read(functions: &[Code], defaults: &HashMap<String, usize>) -> Self {
        let sections: Vec<&Code> = functions.iter().filter(|c| shows_sections(c)).collect();
        if sections.is_empty() {
            return Self::default();
        }

        let toggles = find_toggles(functions, &sections, defaults);
        let wardrobe = Self {
            functions: Vec::new(),
            toggles,
        };
        let chosen = wardrobe.defaults();
        let functions = sections
            .into_iter()
            .filter(|code| {
                let start = looks(code, &wardrobe.values(&chosen));
                let mixed = start.iter().any(|(_, slots)| {
                    slots.values().any(|s| s.hidden) && slots.values().any(|s| !s.hidden)
                });
                mixed
                    || (0..wardrobe.toggles.len()).any(|toggle| {
                        wardrobe
                            .alternatives(toggle, &chosen)
                            .any(|other| looks(code, &wardrobe.values(&other)) != start)
                    })
            })
            .cloned()
            .collect();

        Self {
            functions,
            ..wardrobe
        }
    }

    fn merge(&mut self, other: Self) {
        if other.functions.is_empty() {
            return;
        }

        self.functions.extend(other.functions);
        for toggle in other.toggles {
            match self.toggles.iter_mut().find(|t| t.name == toggle.name) {
                Some(known) => {
                    for value in toggle.values {
                        if !known.values.contains(&value) {
                            known.values.push(value);
                        }
                    }
                }
                None => self.toggles.push(toggle),
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.functions.is_empty()
    }

    pub(crate) fn defaults(&self) -> Vec<usize> {
        self.toggles.iter().map(|t| t.default).collect()
    }

    pub(crate) fn alternatives(
        &self,
        toggle: usize,
        chosen: &[usize],
    ) -> impl Iterator<Item = Vec<usize>> {
        let options = self.toggles.get(toggle).map_or(0, |t| t.values.len());
        (0..options)
            .filter(move |option| chosen.get(toggle) != Some(option))
            .map(move |option| {
                let mut other = chosen.to_vec();
                other[toggle] = option;
                other
            })
    }

    fn values(&self, chosen: &[usize]) -> HashMap<&str, usize> {
        self.toggles
            .iter()
            .zip(chosen)
            .filter_map(|(t, &option)| Some((t.name.as_str(), *t.values.get(option)?)))
            .collect()
    }

    pub(crate) fn overrides(
        &self,
        meshes: &[String],
        chosen: &[usize],
    ) -> HashMap<String, SlotOverrides> {
        let values = self.values(chosen);
        let looks: Looks = self
            .functions
            .iter()
            .flat_map(|code| looks(code, &values))
            .collect();

        meshes
            .iter()
            .map(|mesh| {
                let name = mesh.rsplit('/').next().unwrap_or(mesh);
                let object = format!("{mesh}.{name}").to_ascii_lowercase();
                let mut slots = SlotOverrides::new();
                for (text, look) in &looks {
                    if object.contains(&text.to_ascii_lowercase()) {
                        for (slot, change) in look {
                            slots.entry(*slot).or_insert_with(|| change.clone());
                        }
                    }
                }
                (mesh.clone(), slots)
            })
            .collect()
    }
}

#[derive(Debug, Default)]
pub(crate) struct Script {
    pub outfits: Vec<ScriptedOutfit>,
    pub always_hidden: Vec<&'static str>,
    pub wardrobe: Wardrobe,
    pub menus: Vec<MeshMenu>,
}

impl Script {
    pub(crate) fn read(pkg: &Package, usmap: Option<&Usmap>) -> Self {
        let functions: Vec<Code> = (0..pkg.header.exports.len())
            .filter(|&i| pkg.export_class(i) == "Function")
            .filter_map(|i| find_bytecode(pkg.export_data(i).ok()?))
            .map(|code| statements(pkg, code))
            .collect();
        let defaults = default_values(pkg, usmap);
        let mut script = Self {
            wardrobe: Wardrobe::read(&functions, &defaults),
            menus: MeshMenu::read(&functions, &defaults, &button_names(pkg))
                .into_iter()
                .collect(),
            ..Default::default()
        };

        for code in functions {
            script.run(code);
        }

        script
    }

    pub(crate) fn merge(&mut self, other: Self) {
        for outfit in other.outfits {
            self.keep(Some(outfit));
        }
        self.always_hidden.extend(other.always_hidden);
        self.wardrobe.merge(other.wardrobe);
        self.menus.extend(other.menus);
    }

    pub(crate) fn outfit(&self, body: &str) -> Option<&ScriptedOutfit> {
        self.outfits
            .iter()
            .find(|o| o.body.eq_ignore_ascii_case(body))
    }

    fn run(&mut self, statements: Code) {
        let mut paths: HashMap<String, String> = HashMap::new();
        let mut meshes: HashMap<String, String> = HashMap::new();
        let mut materials: HashMap<String, (String, usize)> = HashMap::new();
        let mut outfit: Option<ScriptedOutfit> = None;
        let mut condition: Option<&'static str> = None;

        for (_, statement) in statements {
            let matched_slot = condition.take();
            match statement {
                Expr::Branch(_, test) => condition = contains_slot(&test),
                Expr::Assign(target, value) => {
                    let Expr::Var(target) = *target else { continue };
                    materials.remove(&target);

                    if let Some((Expr::Var(component), name, args)) = value.method()
                        && name == "CreateDynamicMaterialInstance"
                        && let Some(Expr::Int(slot)) = args.first()
                    {
                        materials.insert(target.clone(), (component.clone(), *slot));
                    }

                    match value.path(&paths) {
                        Some(path) => paths.insert(target, path),
                        None => paths.remove(&target),
                    };
                }
                call => {
                    let Some((Expr::Var(target), name, args)) = call.method() else {
                        continue;
                    };

                    match name {
                        "SetSkinnedAssetAndUpdate" | "SetSkeletalMesh" | "SetSkeletalMeshAsset" => {
                            let Some(mesh) = args.first().and_then(|a| a.path(&paths)) else {
                                continue;
                            };
                            meshes.insert(target.clone(), mesh.to_ascii_lowercase());

                            if is_body(&mesh) {
                                self.keep(outfit.take());
                                outfit = Some(ScriptedOutfit {
                                    body: mesh,
                                    ..Default::default()
                                });
                            } else if let Some(outfit) = &mut outfit
                                && let Some(slot) = character::slot_of(&mesh)
                            {
                                outfit.components.insert(slot, mesh);
                            }
                        }
                        "SetMaterial" => {
                            if let Some(outfit) = &mut outfit
                                && let Some(mesh) = meshes.get(target)
                                && let Some(Expr::Int(slot)) = args.first()
                            {
                                let slots = outfit.overrides.entry(mesh.clone()).or_default();
                                let material = args.get(1).and_then(|a| a.path(&paths));
                                slots.insert(
                                    *slot,
                                    MaterialOverride {
                                        material,
                                        ..Default::default()
                                    },
                                );
                            }
                        }
                        "SetTextureParameterValue" => {
                            if let Some(outfit) = &mut outfit
                                && let Some((component, slot)) = materials.get(target)
                                && let Some(mesh) = meshes.get(component)
                                && let [Expr::Name(param), texture, ..] = args
                                && let Some(texture) = texture.path(&paths)
                            {
                                outfit
                                    .overrides
                                    .entry(mesh.clone())
                                    .or_default()
                                    .entry(*slot)
                                    .or_default()
                                    .textures
                                    .insert(param.to_ascii_lowercase(), texture);
                            }
                        }
                        "SetVisibility" => {
                            let Some(Expr::Bool(visible)) = args.first() else {
                                continue;
                            };
                            if let Some(slot) = matched_slot {
                                if !visible && !self.always_hidden.contains(&slot) {
                                    self.always_hidden.push(slot);
                                }
                            } else if let Some(outfit) = &mut outfit
                                && let Some(slot) = character::slot_of(target)
                            {
                                outfit.hidden.retain(|s| *s != slot);
                                if !visible {
                                    outfit.hidden.push(slot);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        self.keep(outfit);
    }

    fn keep(&mut self, outfit: Option<ScriptedOutfit>) {
        if let Some(outfit) = outfit
            && self.outfit(&outfit.body).is_none()
        {
            self.outfits.push(outfit);
        }
    }
}

fn shows_sections(code: &[(usize, Expr)]) -> bool {
    let mut found = false;
    for (_, statement) in code {
        statement.visit(&mut |e| {
            found |= matches!(e, Expr::Call(name, _) if name == "ShowMaterialSection");
        });
    }
    found
}

fn default_values(pkg: &Package, usmap: Option<&Usmap>) -> HashMap<String, usize> {
    let ctx = PropCtx { pkg, usmap };
    let mut defaults = HashMap::new();

    for (index, export) in pkg.header.exports.iter().enumerate() {
        if !export.object_name.starts_with("Default__") {
            continue;
        }
        let Ok(data) = pkg.export_data(index) else {
            continue;
        };

        let class = pkg.export_class(index);
        let mut reader = Reader::new(data);
        let Ok(properties) = ctx.read_object(&mut reader, &class, export.object_flags) else {
            continue;
        };

        for property in properties {
            if let Some(value) = as_toggle_value(&property.value) {
                defaults.insert(property.name, value);
            }
        }
    }

    defaults
}

fn as_toggle_value(value: &Value) -> Option<usize> {
    match value {
        Value::Bool(b) => Some(usize::from(*b)),
        Value::Int(n) => usize::try_from(*n).ok(),
        Value::Byte(n) => Some(usize::from(*n)),
        _ => None,
    }
}

fn button_names(pkg: &Package) -> HashMap<usize, String> {
    let widget = pkg.path.rsplit('/').next().unwrap_or_default();
    let prefix = format!("BndEvt__{widget}_");
    (0..pkg.header.exports.len())
        .filter_map(|i| {
            let name = pkg.header.exports[i].object_name.strip_prefix(&prefix)?;
            let (button, _) = name.split_once("_K2Node_")?;
            let label = button.strip_prefix("Btn_").unwrap_or(button);
            let code = statements(pkg, find_bytecode(pkg.export_data(i).ok()?)?);
            let (call, args) = code.first()?.1.call()?;
            let [Expr::Int(offset)] = args else {
                return None;
            };

            call.starts_with("ExecuteUbergraph_")
                .then(|| (*offset, label.to_string()))
        })
        .collect()
}

fn find_toggles(
    functions: &[Code],
    sections: &[&Code],
    defaults: &HashMap<String, usize>,
) -> Vec<Toggle> {
    let mut numbers: HashMap<&str, BTreeSet<usize>> = HashMap::new();
    let mut flipped: HashSet<&str> = HashSet::new();
    for (_, statement) in functions.iter().flatten() {
        statement.visit(&mut |e| match e {
            Expr::Assign(target, value) => {
                if let (Expr::Var(name), Expr::Int(n)) = (&**target, &**value) {
                    numbers.entry(name).or_default().insert(*n);
                }
            }
            Expr::Call(call, args) => match (call.as_str(), args.as_slice()) {
                ("Not_PreBool", [Expr::Var(name)]) => {
                    flipped.insert(name);
                }
                (
                    "EqualEqual_IntInt"
                    | "EqualEqual_ByteByte"
                    | "NotEqual_IntInt"
                    | "NotEqual_ByteByte",
                    [Expr::Var(name), Expr::Int(n)] | [Expr::Int(n), Expr::Var(name)],
                ) => {
                    numbers.entry(name).or_default().insert(*n);
                }
                _ => {}
            },
            _ => {}
        });
    }

    let mut names: Vec<&str> = Vec::new();
    let mut guards: HashSet<&str> = HashSet::new();
    for code in sections {
        let mut assigned: HashSet<&str> = HashSet::new();
        for (_, statement) in *code {
            let (target, value) = match statement {
                Expr::Assign(target, value) => (Some(&**target), &**value),
                other => (None, other),
            };
            if let Expr::Branch(_, test) | Expr::PopFlow(Some(test)) = value
                && let Expr::Var(name) = &**test
            {
                guards.insert(name);
            }
            value.visit(&mut |e| {
                if let Expr::Var(name) = e
                    && !assigned.contains(name.as_str())
                    && !names.contains(&name.as_str())
                {
                    names.push(name);
                }
            });
            if let Some(Expr::Var(name)) = target {
                assigned.insert(name);
            }
        }
    }

    names
        .into_iter()
        .filter(|name| !guards.contains(name) || flipped.contains(name))
        .map(|name| {
            let default = defaults.get(name).copied().unwrap_or(0);
            let mut values = numbers
                .remove(name)
                .unwrap_or_else(|| BTreeSet::from([0, 1]));
            values.insert(default);
            let values: Vec<usize> = values.into_iter().collect();
            Toggle {
                name: name.to_string(),
                default: values.iter().position(|v| *v == default).unwrap_or(0),
                values,
            }
        })
        .collect()
}

fn look_of(looks: &mut Looks, mesh: &str) -> usize {
    looks
        .iter()
        .position(|(m, _)| m == mesh)
        .unwrap_or_else(|| {
            looks.push((mesh.to_string(), SlotOverrides::new()));
            looks.len() - 1
        })
}

fn looks(code: &[(usize, Expr)], toggles: &HashMap<&str, usize>) -> Looks {
    let paths = HashMap::new();
    let mut looks: Looks = Vec::new();
    let mut mesh: Option<usize> = None;
    let mut values: HashMap<&str, Option<usize>> =
        toggles.iter().map(|(name, v)| (*name, Some(*v))).collect();
    let mut materials: HashMap<&str, (usize, usize)> = HashMap::new();
    let mut flow: Vec<usize> = Vec::new();
    let mut visited = vec![false; code.len()];
    let mut at = 0;

    while let Some((_, statement)) = code.get(at) {
        if std::mem::replace(&mut visited[at], true) {
            break;
        }

        at += 1;
        let jump = match statement {
            Expr::Return => break,
            Expr::Jump(to) => Some(*to),
            Expr::Branch(to, test) => (!test.holds(&values)).then_some(*to),
            Expr::PushFlow(to) => {
                flow.push(*to);
                continue;
            }
            Expr::PopFlow(test) if test.as_ref().is_none_or(|t| !t.holds(&values)) => {
                let Some(to) = flow.pop() else { break };
                Some(to)
            }
            _ => None,
        };
        if let Some(to) = jump {
            let Ok(next) = code.binary_search_by_key(&to, |(offset, _)| *offset) else {
                break;
            };
            at = next;
            continue;
        }

        let (assigned, value) = match statement {
            Expr::Assign(target, value) => match &**target {
                Expr::Var(name) => (Some(name.as_str()), &**value),
                _ => (None, &**value),
            },
            call => (None, call),
        };
        if let Some(name) = assigned {
            let constant = value.constant(&values);
            values.insert(name, constant);
            materials.remove(name);
        }
        let Some((name, args)) = value.call() else {
            continue;
        };

        if name == "Contains"
            && let [_, Expr::Text(text), ..] = args
            && character::slot_of(text).is_some()
        {
            mesh = Some(look_of(&mut looks, text));
            continue;
        }

        let Some(target) = value.method().and_then(|(object, ..)| object.variable()) else {
            continue;
        };

        if name == "SetTextureParameterValue" {
            if let [Expr::Name(param), texture, ..] = args
                && let Some((look, slot)) = materials.get(target)
                && let Some(texture) = texture.path(&paths)
            {
                let changed = looks[*look].1.entry(*slot).or_default();
                changed.textures.insert(param.to_ascii_lowercase(), texture);
            }
            continue;
        }

        if !SECTION_CALLS.contains(&name) {
            continue;
        }

        let look = mesh.unwrap_or_else(|| {
            look_of(
                &mut looks,
                character::slot_of(target).unwrap_or(character::BODY),
            )
        });
        match (name, args) {
            ("ShowMaterialSection", [Expr::Int(slot), _, shown, lod]) => {
                if let Some(shown) = shown.constant(&values)
                    && lod.constant(&values).unwrap_or(0) == 0
                {
                    looks[look].1.entry(*slot).or_default().hidden = shown == 0;
                }
            }
            ("CreateDynamicMaterialInstance", [Expr::Int(slot), ..]) => {
                if let Some(variable) = assigned {
                    materials.insert(variable, (look, *slot));
                }
            }
            ("SetMaterial", [Expr::Int(slot), material]) => {
                let source = match material {
                    Expr::Var(name) => materials
                        .get(name.as_str())
                        .and_then(|(look, slot)| looks[*look].1.get(slot)),
                    _ => None,
                };
                let changed = source.cloned().unwrap_or_else(|| MaterialOverride {
                    material: material.path(&paths),
                    ..Default::default()
                });
                let slots = &mut looks[look].1;
                let hidden = slots.get(slot).is_some_and(|s| s.hidden);
                slots.insert(*slot, MaterialOverride { hidden, ..changed });
            }
            _ => {}
        }
    }

    looks
}

fn contains_slot(test: &Expr) -> Option<&'static str> {
    let (name, args) = test.call()?;
    match args {
        [_, Expr::Text(text), ..] if name == "Contains" => {
            character::slot_of(text).filter(|s| *s != character::BODY)
        }
        _ => None,
    }
}

fn find_bytecode(data: &[u8]) -> Option<&[u8]> {
    let size_at = |at: usize| -> Option<usize> {
        let bytes = data.get(at..at + 4)?.try_into().ok()?;
        usize::try_from(i32::from_le_bytes(bytes)).ok()
    };
    (0..data.len().saturating_sub(8))
        .filter_map(|at| {
            let (in_memory, stored) = (size_at(at)?, size_at(at + 4)?);
            let code = data.get(at + 8..(at + 8).checked_add(stored)?)?;
            (code.last() == Some(&END_OF_SCRIPT)
                && in_memory < stored.saturating_mul(6)
                && stored < in_memory.saturating_mul(3))
            .then_some(code)
        })
        .max_by_key(|code| code.len())
}

fn statements(pkg: &Package, code: &[u8]) -> Code {
    let mut decoder = Decoder {
        pkg,
        r: Reader::new(code),
        depth: 0,
        extra: 0,
    };
    let mut out = Vec::new();
    while decoder.r.remaining() > 0 {
        let offset = decoder.r.pos().saturating_add_signed(decoder.extra);
        match decoder.expr() {
            Ok(e) => out.push((offset, e)),
            Err(e) => {
                log::debug!("{}: blueprint function cut short: {e:#}", pkg.path);
                break;
            }
        }
    }
    
    out
}

struct Decoder<'a> {
    pkg: &'a Package,
    r: Reader<'a>,
    depth: usize,
    extra: isize,
}

impl Decoder<'_> {
    fn name(&mut self) -> Result<String> {
        self.extra += 4;
        self.pkg.read_name(&mut self.r)
    }

    fn object(&mut self) -> Result<Option<String>> {
        self.extra += 4;
        let index = self.r.i32()?;
        Ok(self.pkg.object_path(index))
    }

    fn function(&mut self) -> Result<String> {
        self.extra += 4;
        let index = self.r.i32()?;
        Ok(self.pkg.resolve(index).map(|o| o.name).unwrap_or_default())
    }

    fn offset(&mut self) -> Result<usize> {
        Ok(usize::try_from(self.r.u32()?)?)
    }

    fn field(&mut self) -> Result<String> {
        let mut path = String::new();
        for _ in 0..self.r.count(8)? {
            path = self.pkg.read_name(&mut self.r)?;
            self.extra -= 8;
        }
        self.r.skip(4)?;
        Ok(path)
    }

    fn until(&mut self, end: u8) -> Result<Vec<Expr>> {
        let mut out = Vec::new();
        loop {
            if self.r.clone().u8()? == end {
                self.r.skip(1)?;
                return Ok(out);
            }
            out.push(self.expr()?);
        }
    }

    fn skip_exprs(&mut self, count: usize) -> Result<Expr> {
        for _ in 0..count {
            self.expr()?;
        }
        Ok(Expr::Other)
    }

    fn boxed(&mut self) -> Result<Box<Expr>> {
        self.expr().map(Box::new)
    }

    fn expr(&mut self) -> Result<Expr> {
        if self.depth >= MAX_DEPTH {
            bail!("expression nested too deeply");
        }
        self.depth += 1;
        let expr = self.decode();
        self.depth -= 1;
        expr
    }

    fn decode(&mut self) -> Result<Expr> {
        let op = self.r.u8()?;
        Ok(match op {
            0x00 | 0x01 | 0x02 | 0x48 | 0x6c => Expr::Var(self.field()?),
            0x04 => {
                self.expr()?;
                Expr::Return
            }
            0x4e | 0x51 | 0x5d => self.skip_exprs(1)?,
            0x06 => Expr::Jump(self.offset()?),
            0x07 => Expr::Branch(self.offset()?, self.boxed()?),
            0x4c => Expr::PushFlow(self.offset()?),
            0x4d => Expr::PopFlow(None),
            0x4f => Expr::PopFlow(Some(self.boxed()?)),
            0x09 => {
                self.r.skip(3)?;
                self.skip_exprs(1)?
            }
            0x0f => {
                self.field()?;
                Expr::Assign(self.boxed()?, self.boxed()?)
            }
            0x14 | 0x43 | 0x44 | 0x5f | 0x60 => Expr::Assign(self.boxed()?, self.boxed()?),
            0x12 | 0x19 | 0x1a => {
                let object = self.boxed()?;
                self.r.skip(4)?;
                self.field()?;
                Expr::Member(object, self.boxed()?)
            }
            0x13 | 0x2e | 0x52 | 0x54 | 0x55 => {
                self.extra += 4;
                self.r.skip(4)?;
                self.expr()?
            }
            0x18 | 0x5b => {
                self.r.skip(4)?;
                self.expr()?
            }
            0x1b | 0x45 => {
                let name = self.name()?;
                Expr::Call(name, self.until(0x16)?)
            }
            0x1c | 0x46 | 0x68 => {
                let name = self.function()?;
                Expr::Call(name, self.until(0x16)?)
            }
            0x1d => usize::try_from(self.r.i32()?).map_or(Expr::Other, Expr::Int),
            0x24 | 0x2c => Expr::Int(self.r.u8()?.into()),
            0x25 => Expr::Int(0),
            0x26 => Expr::Int(1),
            0x27 => Expr::Bool(true),
            0x28 => Expr::Bool(false),
            0x1e => {
                self.r.skip(4)?;
                Expr::Other
            }
            0x35..=0x37 => {
                self.r.skip(8)?;
                Expr::Other
            }
            0x1f => {
                let mut text = Vec::new();
                loop {
                    match self.r.u8()? {
                        0 => break,
                        b => text.push(b),
                    }
                }
                Expr::Text(String::from_utf8_lossy(&text).into_owned())
            }
            0x34 => {
                let mut text = Vec::new();
                loop {
                    match self.r.u16()? {
                        0 => break,
                        c => text.push(c),
                    }
                }
                Expr::Text(String::from_utf16_lossy(&text))
            }
            0x20 => Expr::Object(self.object()?),
            0x21 => Expr::Name(self.name()?),
            0x22 | 0x23 => {
                self.r.skip(24)?;
                Expr::Other
            }
            0x29 => match self.r.u8()? {
                0 => Expr::Other,
                1 => self.skip_exprs(3)?,
                2 | 3 => self.skip_exprs(1)?,
                4 => {
                    self.extra += 4;
                    self.r.skip(4)?;
                    self.skip_exprs(2)?
                }
                kind => bail!("unknown text literal {kind}"),
            },
            0x2a => Expr::Object(None),
            0x2f => {
                self.extra += 4;
                self.r.skip(8)?;
                self.until(0x30)?;
                Expr::Other
            }
            0x31 => {
                self.expr()?;
                self.until(0x32)?;
                Expr::Other
            }
            0x33 => {
                self.field()?;
                Expr::Other
            }
            0x38 => {
                self.r.skip(1)?;
                self.expr()?
            }
            0x42 => {
                self.field()?;
                self.skip_exprs(1)?
            }
            0x4b => {
                self.name()?;
                Expr::Other
            }
            0x61 => {
                self.name()?;
                self.skip_exprs(2)?
            }
            0x5c | 0x62 | 0x6b => self.skip_exprs(2)?,
            0x64 => {
                self.field()?;
                self.skip_exprs(1)?
            }
            0x65 => {
                self.field()?;
                self.r.skip(4)?;
                self.until(0x66)?;
                Expr::Other
            }
            0x67 => self.expr()?,
            0x69 => {
                let cases = self.r.u16()?;
                self.r.skip(4)?;
                self.expr()?;
                for _ in 0..cases {
                    self.expr()?;
                    self.r.skip(4)?;
                    self.expr()?;
                }
                self.skip_exprs(1)?
            }
            0x0b | 0x15 | 0x16 | 0x17 | 0x2d | 0x50 | 0x53 | 0x5a | 0x5e => Expr::Other,
            _ => bail!("unknown opcode {op:#x} at {}", self.r.pos()),
        })
    }
}
