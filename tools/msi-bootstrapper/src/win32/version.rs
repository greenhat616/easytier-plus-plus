//! VERSIONINFO resource for Explorer and the elevation prompt.
use super::wide;
use crate::model::Manifest;

fn align(buf: &mut Vec<u8>) {
    buf.resize(buf.len().next_multiple_of(4), 0)
}
fn words(text: &str) -> Vec<u8> {
    wide(text).into_iter().flat_map(u16::to_le_bytes).collect()
}
fn block(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0, 0];
    let length = if text { value.len() / 2 } else { value.len() };
    b.extend((length as u16).to_le_bytes());
    b.extend(u16::from(text).to_le_bytes());
    b.extend(words(key));
    align(&mut b);
    b.extend(value);
    for child in children {
        align(&mut b);
        b.extend(child)
    }
    let n = b.len() as u16;
    b[..2].copy_from_slice(&n.to_le_bytes());
    b
}

pub(super) fn info(m: &Manifest) -> Vec<u8> {
    let mut fields =
        m.id.version
            .split('.')
            .map(|n| n.parse::<u16>().unwrap_or_default() as u32)
            .chain(std::iter::repeat(0));
    let mut pair = || fields.next().unwrap_or_default() << 16 | fields.next().unwrap_or_default();
    let (hi, lo) = (pair(), pair());
    let fixed = [
        0xfeef04bd, 0x10000, hi, lo, hi, lo, 0x3f, 0, 0x40004, 1, 0, 0, 0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect::<Vec<_>>();
    let description = format!("{} Setup", m.brand.name);
    let strings = [
        ("FileDescription", &description),
        ("ProductName", &m.brand.name),
        ("FileVersion", &m.id.version),
        ("ProductVersion", &m.display),
    ]
    .map(|(k, v)| block(k, true, &words(v), &[]));
    let table = block("040904B0", true, &[], &strings);
    let translation = block("Translation", false, &[9, 4, 176, 4], &[]);
    block(
        "VS_VERSION_INFO",
        false,
        &fixed,
        &[
            block("StringFileInfo", true, &[], &[table]),
            block("VarFileInfo", true, &[], &[translation]),
        ],
    )
}
