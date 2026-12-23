//! Struct layouts read from compiled SPIR-V, for the tests that compare them with the bytes the
//! Rust side writes.

use std::collections::HashMap;

/// A member of a struct in a buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub name: String,
    pub offset: usize,
    /// Of a matrix: the stride of its vectors, and whether SPIR-V calls it row major. Slang names
    /// the rows of its matrices columns in SPIR-V, so `column_major` in Slang is `true` here.
    pub matrix: Option<(usize, bool)>,
}

fn text(words: &[u32]) -> String {
    let bytes: Vec<u8> = words
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .take_while(|&b| b != 0)
        .collect();
    String::from_utf8(bytes).unwrap()
}

/// The members of struct `name` (`View` finds `View_std140`), in order.
pub fn members(spirv: &[u8], name: &str) -> Vec<Member> {
    let words: Vec<u32> = spirv
        .as_chunks()
        .0
        .iter()
        .map(|w| u32::from_le_bytes(*w))
        .collect();
    let mut names = HashMap::new();
    let mut members: HashMap<(u32, u32), Member> = HashMap::new();
    let mut at = 5;
    while at < words.len() {
        let (count, opcode) = ((words[at] >> 16) as usize, words[at] & 0xffff);
        let args = &words[at + 1..at + count];
        let empty = || Member {
            name: String::new(),
            offset: usize::MAX,
            matrix: None,
        };
        match opcode {
            5 => {
                names.insert(text(&args[1..]), args[0]);
            }
            6 => {
                let entry = members.entry((args[0], args[1]));
                entry.or_insert_with(empty).name = text(&args[2..]);
            }
            72 => {
                let entry = members.entry((args[0], args[1]));
                let entry = entry.or_insert_with(empty);
                match args[2] {
                    35 => entry.offset = args[3] as usize,
                    4 => entry.matrix = Some((entry.matrix.map_or(0, |m| m.0), true)),
                    5 => entry.matrix = Some((entry.matrix.map_or(0, |m| m.0), false)),
                    7 => {
                        entry.matrix = Some((args[3] as usize, entry.matrix.is_some_and(|m| m.1)));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        at += count;
    }
    let id = ["", "_std140", "_std430"]
        .iter()
        .find_map(|suffix| names.get(&format!("{name}{suffix}")))
        .unwrap_or_else(|| panic!("no struct {name}"));
    (0..)
        .map_while(|index| members.get(&(*id, index)).cloned())
        .collect()
}

/// The `f32` that the shader reads in `lane` of member `name`; for a matrix, `lane` counts down
/// its columns.
pub fn read(bytes: &[u8], members: &[Member], name: &str, lane: usize) -> f32 {
    let member = members.iter().find(|m| m.name == name).unwrap();
    let at = match member.matrix {
        Some((stride, column_major)) => {
            assert!(column_major, "{name} is not column_major");
            member.offset + lane / 4 * stride + lane % 4 * 4
        }
        None => member.offset + lane * 4,
    };
    f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
