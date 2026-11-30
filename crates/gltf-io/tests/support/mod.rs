use base64::Engine;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct Fixture {
    pub bytes: Vec<u8>,
}
impl Fixture {
    pub fn new() -> Self {
        Self {
            bytes: vec![1, 2, 3, 4],
        }
    }
    fn json(&self, uri: &str) -> String {
        format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":4,"uri":"{uri}"}}],"bufferViews":[{{"buffer":0,"byteLength":4}}],"images":[]}}"#
        )
    }
    pub fn gltf(&self, dir: &Path) -> PathBuf {
        let path = dir.join("fixture.gltf");
        let uri = format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&self.bytes)
        );
        fs::write(&path, self.json(&uri)).unwrap();
        path
    }
    pub fn gltf_with_external(&self, dir: &Path) -> PathBuf {
        fs::write(dir.join("data.bin"), &self.bytes).unwrap();
        let path = dir.join("fixture.gltf");
        fs::write(&path, self.json("data.bin")).unwrap();
        path
    }
    pub fn glb(&self, dir: &Path) -> PathBuf {
        let mut json = self.json("");
        json = json.replace(",\"uri\":\"\"", "");
        let mut json_bytes = json.into_bytes();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let mut bin = self.bytes.clone();
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut out = b"glTF".to_vec();
        out.extend(2u32.to_le_bytes());
        out.extend((total as u32).to_le_bytes());
        out.extend((json_bytes.len() as u32).to_le_bytes());
        out.extend(0x4e4f534au32.to_le_bytes());
        out.extend(json_bytes);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(0x004e4942u32.to_le_bytes());
        out.extend(bin);
        let path = dir.join("fixture.glb");
        fs::write(&path, out).unwrap();
        path
    }
}
