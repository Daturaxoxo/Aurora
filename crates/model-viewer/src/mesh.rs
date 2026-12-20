#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb {
    pub fn from_points(points: &[[f32; 3]]) -> Option<Self> {
        let first = *points.first()?;
        let mut b = Aabb {
            min: first,
            max: first,
        };
        for p in points {
            for i in 0..3 {
                b.min[i] = b.min[i].min(p[i]);
                b.max[i] = b.max[i].max(p[i]);
            }
        }
        Some(b)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MeshDetail {
    Full,
    Preview,
}

#[derive(Debug, Clone)]
pub struct MeshData {
    pub name: String,
    pub lods: Vec<LodData>,
    pub materials: Vec<MaterialSlot>,
    pub bounds: Aabb,
    pub skeleton: Option<Skeleton>,
}

#[derive(Debug, Clone, Default)]
pub struct LodData {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tangents: Vec<[f32; 4]>,
    pub uvs: Vec<Vec<[f32; 2]>>,
    pub colors: Option<Vec<[u8; 4]>>,
    pub indices: Vec<u32>,
    pub sections: Vec<Section>,
    pub skin: Option<SkinData>,
    pub morphs: Vec<Morph>,
}

pub const MAX_INFLUENCES: usize = 8;

#[derive(Debug, Clone, Default)]
pub struct SkinData {
    pub joints: Vec<[u16; MAX_INFLUENCES]>,
    pub weights: Vec<[f32; MAX_INFLUENCES]>,
}

#[derive(Debug, Clone)]
pub struct Morph {
    pub name: String,
    pub deltas: Vec<MorphDelta>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MorphDelta {
    pub vertex: u32,
    pub position: [f32; 3],
    pub normal: [f32; 3],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub rotation: [f32; 4],
    pub translation: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Debug, Clone)]
pub struct Bone {
    pub name: String,
    pub parent: Option<usize>,
    pub local: Transform,
    pub inverse_bind: [[f32; 4]; 4],
}

#[derive(Debug, Clone, Default)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section {
    pub material_index: u32,
    pub first_index: u32,
    pub index_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialSlot {
    pub name: String,
    pub material_path: Option<String>,
}

const UNITS_TO_METRES: f32 = 0.01;

pub(crate) fn position(v: [f32; 3]) -> [f32; 3] {
    [
        v[0] * UNITS_TO_METRES,
        v[2] * UNITS_TO_METRES,
        v[1] * UNITS_TO_METRES,
    ]
}

pub(crate) fn direction(v: [f32; 3]) -> [f32; 3] {
    [v[0], v[2], v[1]]
}

pub(crate) fn tangent(v: [f32; 3], ue_bitangent_sign: f32) -> [f32; 4] {
    [v[0], v[2], v[1], -ue_bitangent_sign]
}

pub(crate) fn rotation(q: [f64; 4]) -> [f32; 4] {
    [-q[0] as f32, -q[2] as f32, -q[1] as f32, q[3] as f32]
}

pub(crate) fn scale(v: [f64; 3]) -> [f32; 3] {
    [v[0] as f32, v[2] as f32, v[1] as f32]
}

type Mat4 = [[f32; 4]; 4];

impl Transform {
    pub fn matrix(&self) -> Mat4 {
        let [x, y, z, w] = self.rotation;
        let [sx, sy, sz] = self.scale;
        let [tx, ty, tz] = self.translation;
        [
            [
                (1.0 - 2.0 * (y * y + z * z)) * sx,
                2.0 * (x * y + z * w) * sx,
                2.0 * (x * z - y * w) * sx,
                0.0,
            ],
            [
                2.0 * (x * y - z * w) * sy,
                (1.0 - 2.0 * (x * x + z * z)) * sy,
                2.0 * (y * z + x * w) * sy,
                0.0,
            ],
            [
                2.0 * (x * z + y * w) * sz,
                2.0 * (y * z - x * w) * sz,
                (1.0 - 2.0 * (x * x + y * y)) * sz,
                0.0,
            ],
            [tx, ty, tz, 1.0],
        ]
    }
}

pub(crate) fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for (c, col) in out.iter_mut().enumerate() {
        for (r, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

pub(crate) fn affine_inverse(m: &Mat4) -> Option<Mat4> {
    let a = |r: usize, c: usize| m[c][r];
    let det = a(0, 0) * (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1))
        - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0))
        + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0));
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let mut r = [[0.0f32; 3]; 3];
    r[0][0] = (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1)) * inv;
    r[0][1] = (a(0, 2) * a(2, 1) - a(0, 1) * a(2, 2)) * inv;
    r[0][2] = (a(0, 1) * a(1, 2) - a(0, 2) * a(1, 1)) * inv;
    r[1][0] = (a(1, 2) * a(2, 0) - a(1, 0) * a(2, 2)) * inv;
    r[1][1] = (a(0, 0) * a(2, 2) - a(0, 2) * a(2, 0)) * inv;
    r[1][2] = (a(0, 2) * a(1, 0) - a(0, 0) * a(1, 2)) * inv;
    r[2][0] = (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0)) * inv;
    r[2][1] = (a(0, 1) * a(2, 0) - a(0, 0) * a(2, 1)) * inv;
    r[2][2] = (a(0, 0) * a(1, 1) - a(0, 1) * a(1, 0)) * inv;
    let t = [m[3][0], m[3][1], m[3][2]];
    let mut out = [[0.0; 4]; 4];
    for c in 0..3 {
        for row in 0..3 {
            out[c][row] = r[row][c];
        }
    }
    for row in 0..3 {
        out[3][row] = -(r[row][0] * t[0] + r[row][1] * t[1] + r[row][2] * t[2]);
    }
    out[3][3] = 1.0;
    Some(out)
}
