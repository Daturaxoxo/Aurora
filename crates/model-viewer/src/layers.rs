use anyhow::{Result, anyhow};
use mlua::chunk::ChunkMode;
use mlua::{HookTriggers, Lua, LuaOptions, StdLib, Table, VmState};

const ENTRY: &str = "\nlocal function wanted(";
const INSTANCE: &str = "\naddInstance(";
const BLOCK_END: &str = "\nend\n";
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const INSTRUCTION_LIMIT: u32 = 5_000_000;

const SETUP: &str = r#"
local stub = setmetatable({}, {})
getmetatable(stub).__index = function() return stub end
getmetatable(stub).__call = function() return stub end
_SP, UE = stub, stub
pcall = function() return false end
xpcall = pcall
load, loadfile, dofile, require, print, collectgarbage = nil
"#;

const QUERY: &str = r#"
if CHOICE then
    S.tab, S.len = CHOICE.tab, CHOICE.len
    for letter, on in pairs(CHOICE.on) do S.on[letter] = on end
end
local function mesh(letter) return ROOT .. PREFIX .. letter .. SUFFIX end
local tabs, shown = {}, {}
for _, tb in ipairs(TABS) do
    local pieces = {}
    for _, i in ipairs(tb.idx) do
        local letter, name = LAYERS[i][1], LAYERS[i][2]
        pieces[#pieces + 1] = {letter = letter, name = name, mesh = mesh(letter), on = S.on[letter] == true}
    end
    local lengths = tb.skirt and VARIANTS and VARIANTS[tb.skirt]
    tabs[#tabs + 1] = {name = tb.name, pieces = pieces, skirt = tb.skirt, lengths = lengths and #lengths or 0}
end
for _, letter in ipairs(ALL) do
    if wanted(letter) then shown[#shown + 1] = mesh(letter) end
end
return {tabs = tabs, shown = shown, base = mesh(BASE), swap = SWAP == true}
"#;

#[derive(Debug, Clone)]
pub(crate) struct Piece {
    letter: String,
    pub name: String,
    pub mesh: String,
    pub on: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Tab {
    pub name: String,
    pub pieces: Vec<Piece>,
    skirt: Option<String>,
    pub lengths: usize,
}

#[derive(Debug)]
pub(crate) struct LayerScript {
    source: String,
    pub base: String,
    pub tabs: Vec<Tab>,
}

impl LayerScript {
    pub(crate) fn find(script: &str) -> Vec<Self> {
        let script = format!("\n{}", script.replace("\r\n", "\n"));
        script
            .match_indices(ENTRY)
            .filter_map(|(entry, _)| {
                let end = entry + script[entry..].find(BLOCK_END)? + BLOCK_END.len();
                let start = script[..entry].rfind(INSTANCE).map_or(0, |at| {
                    script[at + 1..].find('\n').map_or(0, |line| at + 1 + line)
                });
                match Self::read(format!("{}{QUERY}", &script[start..end])) {
                    Ok(layers) => layers,
                    Err(e) => {
                        log::warn!("preview: unreadable layer script: {e:#}");
                        None
                    }
                }
            })
            .collect()
    }

    fn read(source: String) -> Result<Option<Self>> {
        let (base, tabs, swap): (String, Vec<Tab>, bool) = run(&source, None, |result| {
            let mut tabs = Vec::new();
            for tab in result.get::<Table>("tabs")?.sequence_values::<Table>() {
                let tab = tab?;
                let mut pieces = Vec::new();
                for piece in tab.get::<Table>("pieces")?.sequence_values::<Table>() {
                    let piece = piece?;
                    pieces.push(Piece {
                        letter: piece.get("letter")?,
                        name: piece.get("name")?,
                        mesh: piece.get("mesh")?,
                        on: piece.get("on")?,
                    });
                }
                tabs.push(Tab {
                    name: tab.get("name")?,
                    pieces,
                    skirt: tab.get("skirt")?,
                    lengths: tab.get("lengths")?,
                });
            }
            
            Ok((result.get("base")?, tabs, result.get("swap")?))
        })?;
        
        Ok((!swap).then_some(Self { source, base, tabs }))
    }

    pub(crate) fn meshes(&self, tab: &Tab, on: &[bool], length: usize) -> Result<Vec<String>> {
        run(&self.source, Some((tab, on, length)), |result| {
            result.get("shown")
        })
    }
}

fn run<T>(
    source: &str,
    choice: Option<(&Tab, &[bool], usize)>,
    read: impl FnOnce(Table) -> mlua::Result<T>,
) -> Result<T> {
    let evaluate = || {
        let libraries = StdLib::TABLE | StdLib::STRING | StdLib::UTF8 | StdLib::MATH;
        let lua = Lua::new_with(libraries, LuaOptions::default())?;
        lua.set_memory_limit(MEMORY_LIMIT)?;
        lua.load(SETUP).exec()?;

        if let Some((tab, on, length)) = choice {
            let pieces = tab
                .pieces
                .iter()
                .zip(on)
                .map(|(p, on)| (p.letter.as_str(), *on));
            let values = lua.create_table()?;
            values.set("tab", tab.name.as_str())?;
            values.set("on", lua.create_table_from(pieces)?)?;
            values.set(
                "len",
                lua.create_table_from(tab.skirt.iter().map(|s| (s.as_str(), length)))?,
            )?;
            lua.globals().set("CHOICE", values)?;
        }
        
        let limit = HookTriggers::new().every_nth_instruction(INSTRUCTION_LIMIT);
        lua.set_hook(limit, |_, _| -> mlua::Result<VmState> {
            Err(mlua::Error::runtime("the script runs for too long"))
        })?;
        
        read(lua.load(source).set_mode(ChunkMode::Text).eval()?)
    };
    
    evaluate().map_err(|e: mlua::Error| anyhow!("{e}"))
}
