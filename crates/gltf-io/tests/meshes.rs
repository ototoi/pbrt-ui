use base64::Engine;
use gltf_io::{test_meshes::primitive_mesh, test_source::Buffers};
use project::ImportDiagnostic;
use std::collections::BTreeMap;

fn primitive(
    positions: &[u8],
    mode: u32,
    indices: Option<&[u8]>,
    extras: &str,
) -> (gltf::Document, Buffers) {
    let mut bytes = positions.to_vec();
    let mut views = vec![format!(
        r#"{{"buffer":0,"byteOffset":0,"byteLength":{}}}"#,
        positions.len()
    )];
    let mut accessors = vec![format!(
        r#"{{"bufferView":0,"componentType":5126,"count":{},"type":"VEC3","min":[0,0,0],"max":[1,1,1]}}"#,
        positions.len() / 12
    )];
    let mut index_json = String::new();
    if let Some(data) = indices {
        let offset = bytes.len();
        bytes.extend(data);
        views.push(format!(
            r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{}}}"#,
            data.len()
        ));
        let accessor_index = accessors.len();
        accessors.push(format!(
            r#"{{"bufferView":1,"componentType":5123,"count":{},"type":"SCALAR"}}"#,
            data.len() / 2
        ));
        index_json = format!(r#", "indices":{accessor_index}"#);
    }
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{},"uri":"data:application/octet-stream;base64,{}"}}],"bufferViews":[{}],"accessors":[{}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"mode":{mode}{index_json}{extras}}}]}}]}}"#,
        bytes.len(),
        base64::engine::general_purpose::STANDARD.encode(&bytes),
        views.join(","),
        accessors.join(",")
    );
    let doc = gltf::Gltf::from_slice(json.as_bytes()).unwrap().document;
    (doc, Buffers(BTreeMap::from([(0, bytes)])))
}

fn f32_positions(count: usize) -> Vec<u8> {
    (0..count * 3)
        .flat_map(|i| (i as f32).to_le_bytes())
        .collect()
}

#[test]
fn triangulates_strips_and_fans() {
    let positions = f32_positions(5);
    for (mode, expected) in [
        (5, vec![[0, 1, 2], [2, 1, 3], [2, 3, 4]]),
        (6, vec![[0, 1, 2], [0, 2, 3], [0, 3, 4]]),
    ] {
        let (doc, buffers) = primitive(&positions, mode, None, "");
        let mut w = vec![];
        let prim = doc.meshes().next().unwrap().primitives().next().unwrap();
        assert!(
            prim.get(&gltf::Semantic::Positions).is_some(),
            "attrs: {:?}",
            prim.attributes().map(|(s, _)| s).collect::<Vec<_>>()
        );
        let acc = prim.get(&gltf::Semantic::Positions).unwrap();
        assert_eq!(acc.view().unwrap().buffer().index(), 0);
        assert_eq!(buffers.0[&0].len(), positions.len());
        assert_eq!(acc.size(), 12);
        assert_eq!(acc.count(), 5);
        assert_eq!(acc.dimensions(), gltf::accessor::Dimensions::Vec3);
        let mesh = primitive_mesh(&prim, &buffers, &mut w);
        assert!(mesh.is_some(), "warnings: {w:?}");
        let mesh = mesh.unwrap();
        assert_eq!(mesh.triangles, expected);
    }
}

#[test]
fn adds_indices_when_missing() {
    let (doc, buffers) = primitive(&f32_positions(6), 4, None, "");
    let mut w = vec![];
    let mesh = primitive_mesh(
        &doc.meshes().next().unwrap().primitives().next().unwrap(),
        &buffers,
        &mut w,
    );
    assert!(mesh.is_some(), "warnings: {w:?}");
    let mesh = mesh.unwrap();
    assert_eq!(mesh.triangles, vec![[0, 1, 2], [3, 4, 5]]);
}

#[test]
fn reads_positions() {
    let (doc, buffers) = primitive(&f32_positions(3), 4, None, "");
    let mut w: Vec<ImportDiagnostic> = vec![];
    assert_eq!(
        primitive_mesh(
            &doc.meshes().next().unwrap().primitives().next().unwrap(),
            &buffers,
            &mut w
        )
        .unwrap()
        .vertex_count(),
        3
    );
}

#[test]
fn rejects_out_of_range_indices_with_warning() {
    let mut index_bytes = Vec::new();
    for value in [0u16, 1, 3] {
        index_bytes.extend(value.to_le_bytes());
    }
    let (doc, buffers) = primitive(&f32_positions(3), 4, Some(&index_bytes), "");
    let mut w = vec![];
    assert!(
        primitive_mesh(
            &doc.meshes().next().unwrap().primitives().next().unwrap(),
            &buffers,
            &mut w
        )
        .is_none()
    );
    assert_eq!(w[0].code, "gltf_primitive_invalid");
}

#[test]
fn gltf_uvs_are_flipped_to_pbrt_orientation() {
    let mut bytes = f32_positions(3);
    let uv_offset = bytes.len();
    for value in [0.25f32, 0., 0.5, 0.75, 0., 1.] {
        bytes.extend(value.to_le_bytes());
    }
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{},"uri":"data:application/octet-stream;base64,{}"}}],"bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":{uv_offset},"byteLength":24}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,1]}},{{"bufferView":1,"componentType":5126,"count":3,"type":"VEC2"}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"TEXCOORD_0":1}}}}]}}]}}"#,
        bytes.len(),
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    );
    let doc = gltf::Gltf::from_slice(json.as_bytes()).unwrap().document;
    let mut warnings = vec![];
    let got = primitive_mesh(
        &doc.meshes().next().unwrap().primitives().next().unwrap(),
        &Buffers(BTreeMap::from([(0, bytes)])),
        &mut warnings,
    )
    .unwrap();
    assert_eq!(got.uvs.unwrap(), vec![[0.25, 1.], [0.5, 0.25], [0., 0.]]);
}

#[test]
fn vertex_colors_are_kept_as_linear_rgba() {
    let mut bytes = f32_positions(3);
    let offset = bytes.len();
    bytes.extend([255, 0, 51, 0, 0, 255, 0, 0, 0, 0, 255, 0]);
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{},"uri":"data:application/octet-stream;base64,{}"}}],"bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":{offset},"byteLength":12,"byteStride":4}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,1]}},{{"bufferView":1,"componentType":5121,"normalized":true,"count":3,"type":"VEC3"}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"COLOR_0":1}}}}]}}]}}"#,
        bytes.len(),
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    );
    let doc = gltf::Gltf::from_slice(json.as_bytes()).unwrap().document;
    let mut warnings = vec![];
    let got = primitive_mesh(
        &doc.meshes().next().unwrap().primitives().next().unwrap(),
        &Buffers(BTreeMap::from([(0, bytes)])),
        &mut warnings,
    )
    .unwrap();
    assert_eq!(
        got.colors.unwrap(),
        [[1., 0., 0.2, 1.], [0., 1., 0., 1.], [0., 0., 1., 1.]]
    );
    assert_eq!(warnings[0].code, "gltf_vertex_color_unused");
}
