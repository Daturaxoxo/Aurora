// Ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Exports/StaticMesh/
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Objects/Meshes/FPositionVertexBuffer.cs

use anyhow::{Context, Result, bail, ensure};

use crate::archive::Reader;
use crate::mesh::{self, Aabb, LodData, MaterialSlot, MeshData, MeshDetail, Section};
use crate::package::Package;
use crate::properties::{self, Property};
use crate::render::{self, StripFlags};
use crate::version::{Custom, Versions, gates};
use crate::{Unsupported, bulk};

const CDSF_ADJACENCY_DATA: u8 = 1;
const CDSF_REVERSED_INDEX_BUFFER: u8 = 4;
const CDSF_RAY_TRACING_RESOURCES: u8 = 8;
const MAX_TEX_COORDS: i32 = 8;

struct RawSection {
    material_index: i32,
    first_index: u32,
    num_triangles: u32,
}

#[derive(Default)]
pub(crate) struct Buffers {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tangents: Vec<[f32; 4]>,
    pub uvs: Vec<Vec<[f32; 2]>>,
    pub colors: Option<Vec<[u8; 4]>>,
    pub indices: Vec<u32>,
}

pub fn read<'a>(
    pkg: &'a Package,
    export: usize,
    props: &[Property],
    r: &mut Reader<'a>,
    detail: MeshDetail,
) -> Result<MeshData> {
    let v = &pkg.versions;
    v.ensure_supported("StaticMesh")?;
    let strip = StripFlags::read(r)?;
    let cooked = r.bool32()?;
    let _body_setup = r.i32()?;
    let _nav_collision = r.i32()?;
    ensure!(
        strip.editor_stripped(),
        Unsupported("StaticMesh with editor data".into())
    );
    let _lighting_guid = r.guid()?;
    let _sockets = r.vec(4, |r| r.i32())?;
    ensure!(
        cooked && pkg.filter_editor_only(),
        Unsupported("StaticMesh without cooked render data".into())
    );

    let lod_count = r.count(1)?;
    let mut lods = Vec::with_capacity(lod_count);
    for i in 0..lod_count {
        let lod = read_lod(pkg, r, v).with_context(|| format!("LOD {i}"))?;
        lods.extend(lod);
        if detail == MeshDetail::Preview && !lods.is_empty() {
            break;
        }
    }

    let nanite = properties::find(props, "NaniteSettings")
        .and_then(|s| s.as_struct())
        .and_then(|s| properties::find(s, "bEnabled"))
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    if lods.first().is_none_or(|l| l.positions.is_empty()) {
        if nanite {
            bail!(Unsupported(
                "Nanite StaticMesh without fallback render data".into()
            ));
        }
        bail!("StaticMesh has no LOD render data");
    }

    let bounds = Aabb::from_points(&lods[0].positions).context("LOD0 has no vertices")?;
    Ok(MeshData {
        name: pkg.header.exports[export].object_name.clone(),
        lods,
        materials: material_slots(pkg, props),
        bounds,
        skeleton: None,
    })
}

fn material_slots(pkg: &Package, props: &[Property]) -> Vec<MaterialSlot> {
    let Some(list) = properties::find(props, "StaticMaterials").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    list.iter()
        .map(|m| {
            let fields = m.as_struct().unwrap_or_default();
            let name = ["MaterialSlotName", "ImportedMaterialSlotName"]
                .iter()
                .filter_map(|n| properties::find(fields, n).and_then(|v| v.as_name()))
                .find(|n| !n.is_empty() && *n != "None")
                .unwrap_or_default()
                .to_string();
            let material_path = properties::find(fields, "MaterialInterface")
                .and_then(|v| v.as_object())
                .and_then(|i| pkg.object_path(i));
            MaterialSlot {
                name,
                material_path,
            }
        })
        .collect()
}

fn read_section(r: &mut Reader, v: &Versions) -> Result<RawSection> {
    let material_index = r.i32()?;
    let first_index = r.u32()?;
    let num_triangles = r.u32()?;
    let _min_vertex = r.u32()?;
    let _max_vertex = r.u32()?;
    let _enable_collision = r.bool32()?;
    let _cast_shadow = r.bool32()?;
    if v.custom(Custom::Rendering) >= gates::RENDERING_STATIC_MESH_SECTION_FORCE_OPAQUE {
        let _force_opaque = r.bool32()?;
    }
    let _visible_in_ray_tracing = r.bool32()?;
    let _affect_distance_field_lighting = r.bool32()?;
    Ok(RawSection {
        material_index,
        first_index,
        num_triangles,
    })
}

fn read_lod<'a>(pkg: &'a Package, r: &mut Reader<'a>, v: &Versions) -> Result<Option<LodData>> {
    let strip = StripFlags::read(r)?;
    let raw_sections = r.vec(36, |r| read_section(r, v))?;
    if v.ue5_6() {
        render::skip_box_sphere_bounds(r, v)?;
    }
    let _max_deviation = r.f32()?;
    let cooked_out = r.bool32()?;
    let inlined = r.bool32()?;
    if strip.av_stripped() || cooked_out {
        return Ok(None);
    }
    let _has_ray_tracing_geometry = r.u32()?;

    let buffers = if inlined {
        Some(read_buffers(r, v, raw_sections.len())?)
    } else {
        let payload = bulk::read(pkg, r).context("LOD bulk data")?;
        let mut skip = 8 + 4 * 4 + 2 * 4 + 2 * 4 + 5 * 2 * 4;
        if v.custom(Custom::UE5ReleaseStream) < gates::UE5_RELEASE_REMOVING_TESSELLATION {
            skip += 2 * 4;
        }
        if v.static_ray_tracing_header() {
            skip += 6 * 4;
        }
        r.skip(skip)?;
        if payload.is_empty() {
            None
        } else {
            let mut pr = Reader::new(payload);
            let b = read_buffers(&mut pr, v, raw_sections.len())?;
            ensure!(
                pr.remaining() == 0,
                "{} unread bytes after LOD buffers",
                pr.remaining()
            );
            Some(b)
        }
    };
    r.skip(12)?;

    let Some(b) = buffers else {
        return Ok(None);
    };
    let mut sections = Vec::with_capacity(raw_sections.len());
    for (i, s) in raw_sections.iter().enumerate() {
        let index_count = s
            .num_triangles
            .checked_mul(3)
            .context("section triangle count overflow")?;
        let end = s
            .first_index
            .checked_add(index_count)
            .context("section range overflow")?;
        ensure!(
            end as usize <= b.indices.len(),
            "section {i} indices {}..{end} exceed index buffer of {}",
            s.first_index,
            b.indices.len()
        );
        ensure!(
            s.material_index >= 0,
            "section {i} has negative material index"
        );
        sections.push(Section {
            material_index: s.material_index as u32,
            first_index: s.first_index,
            index_count,
        });
    }
    let n = b.positions.len();
    if let Some(&bad) = b.indices.iter().find(|&&i| i as usize >= n) {
        bail!("index {bad} out of range for {n} vertices");
    }
    Ok(Some(LodData {
        positions: b.positions,
        normals: b.normals,
        tangents: b.tangents,
        uvs: b.uvs,
        colors: b.colors,
        indices: b.indices,
        sections,
        skin: None,
        morphs: Vec::new(),
    }))
}

fn read_buffers(r: &mut Reader, v: &Versions, section_count: usize) -> Result<Buffers> {
    let strip = StripFlags::read(r)?;
    let positions = position_buffer(r).context("position buffer")?;
    let mut out = static_mesh_vertex_buffer(r, v).context("static mesh vertex buffer")?;
    ensure!(
        out.normals.is_empty() || out.normals.len() == positions.len(),
        "vertex buffer has {} vertices, position buffer {}",
        out.normals.len(),
        positions.len()
    );
    out.positions = positions;
    out.colors = render::color_vertex_buffer(r).context("color vertex buffer")?;
    if let Some(c) = &out.colors {
        ensure!(
            c.len() == out.positions.len(),
            "color buffer has {} entries for {} vertices",
            c.len(),
            out.positions.len()
        );
    }
    out.indices = render::index_buffer(r).context("index buffer")?;
    if !strip.class_stripped(CDSF_REVERSED_INDEX_BUFFER) {
        render::skip_index_buffer(r).context("reversed index buffer")?;
    }
    render::skip_index_buffer(r).context("depth-only index buffer")?;
    if !strip.class_stripped(CDSF_REVERSED_INDEX_BUFFER) {
        render::skip_index_buffer(r).context("reversed depth-only index buffer")?;
    }
    if !strip.editor_stripped() {
        render::skip_index_buffer(r).context("wireframe index buffer")?;
    }
    if v.custom(Custom::UE5ReleaseStream) < gates::UE5_RELEASE_REMOVING_TESSELLATION
        && !strip.class_stripped(CDSF_ADJACENCY_DATA)
    {
        render::skip_index_buffer(r).context("adjacency index buffer")?;
    }
    if !strip.class_stripped(CDSF_RAY_TRACING_RESOURCES) {
        if v.static_ray_tracing_header() {
            r.skip(6 * 4)?;
        }
        render::skip_bulk_array(r).context("ray tracing geometry")?;
    }
    for _ in 0..=section_count {
        render::skip_weighted_random_sampler(r)?;
    }
    Ok(out)
}

pub(crate) fn position_buffer(r: &mut Reader) -> Result<Vec<[f32; 3]>> {
    let stride = r.i32()?;
    let num = r.i32()?;
    ensure!(stride == 12, "position stride {stride}, expected 12");
    let (_, count) = render::bulk_array_header(r, Some(12))?;
    ensure!(
        num >= 0 && count == num as usize,
        "position buffer holds {count} vertices, header says {num}"
    );
    let floats = r.bytes(count * 12)?.as_chunks::<4>().0;
    Ok(floats
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| mesh::position(p.map(f32::from_le_bytes)))
        .collect())
}

pub(crate) fn static_mesh_vertex_buffer(r: &mut Reader, v: &Versions) -> Result<Buffers> {
    let strip = StripFlags::read(r)?;
    let num_tex_coords = r.i32()?;
    let num_vertices = r.i32()?;
    let full_precision_uvs = r.bool32()?;
    let high_precision_tangents = r.bool32()?;
    ensure!(
        (0..=MAX_TEX_COORDS).contains(&num_tex_coords),
        "invalid texture coordinate count {num_tex_coords}"
    );
    ensure!(num_vertices >= 0, "negative vertex count {num_vertices}");
    let (ntc, nv) = (num_tex_coords as usize, num_vertices as usize);
    let mut out = Buffers::default();
    if strip.av_stripped() {
        return Ok(out);
    }

    let tangent_size = if high_precision_tangents { 16 } else { 8 };
    let (_, count) = render::bulk_array_header(r, Some(tangent_size))?;
    ensure!(
        count == nv,
        "tangent buffer holds {count} vertices, header says {nv}"
    );
    out.normals.reserve(nv);
    out.tangents.reserve(nv);
    for _ in 0..nv {
        let (tx, tz) = if high_precision_tangents {
            (render::packed_rgba16n(r)?, render::packed_rgba16n(r)?)
        } else {
            (render::packed_normal(r, v)?, render::packed_normal(r, v)?)
        };
        out.normals.push(mesh::direction([tz[0], tz[1], tz[2]]));
        let sign = if tz[3] < 0.0 { -1.0 } else { 1.0 };
        out.tangents
            .push(mesh::tangent([tx[0], tx[1], tx[2]], sign));
    }

    let uv_size = if full_precision_uvs { 8 } else { 4 };
    let (_, count) = render::bulk_array_header(r, Some(uv_size))?;
    let tex_verts = if count == nv * ntc {
        nv
    } else {
        nv + if nv > 0 { ntc % 2 } else { 0 }
    };
    ensure!(
        count == tex_verts * ntc,
        "texcoord buffer holds {count} entries, expected {} x {ntc}",
        tex_verts
    );
    out.uvs = vec![Vec::with_capacity(nv); ntc];
    for vi in 0..tex_verts {
        for channel in out.uvs.iter_mut() {
            let uv = if full_precision_uvs {
                [r.f32()?, r.f32()?]
            } else {
                [render::half_to_f32(r.u16()?), render::half_to_f32(r.u16()?)]
            };
            if vi < nv {
                channel.push(uv);
            }
        }
    }
    Ok(out)
}
