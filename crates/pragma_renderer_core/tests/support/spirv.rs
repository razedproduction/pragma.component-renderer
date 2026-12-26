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

/// The arrays in a shader's own memory that it indexes with something it only knows while it runs, by
/// name where there is one: slow on some GPUs (DECISIONS.md #137).
#[allow(dead_code)]
pub fn dynamic_arrays(spirv: &[u8]) -> Vec<String> {
    #[derive(Clone)]
    enum Type {
        Pointer(u32, u32),
        Array(u32),
        Vector(u32),
        Struct(Vec<u32>),
    }
    let words: Vec<u32> = spirv
        .as_chunks()
        .0
        .iter()
        .map(|w| u32::from_le_bytes(*w))
        .collect();
    let (mut names, mut types) = (HashMap::new(), HashMap::new());
    let (mut constants, mut pointers) = (HashMap::new(), HashMap::new());
    let mut found = Vec::new();
    let mut at = 5;
    while at < words.len() {
        let (count, opcode) = ((words[at] >> 16) as usize, words[at] & 0xffff);
        let args = &words[at + 1..at + count];
        match opcode {
            5 => {
                names.insert(args[0], text(&args[1..]));
            }
            // OpTypeVector and OpTypeMatrix, both arrays, OpTypeStruct, OpTypePointer.
            23 | 24 => {
                types.insert(args[0], Type::Vector(args[1]));
            }
            28 | 29 => {
                types.insert(args[0], Type::Array(args[1]));
            }
            30 => {
                types.insert(args[0], Type::Struct(args[1..].to_vec()));
            }
            32 => {
                types.insert(args[0], Type::Pointer(args[1], args[2]));
            }
            43 => {
                constants.insert(args[1], args[2]);
            }
            // OpFunctionParameter and OpVariable: what a chain can start at.
            55 | 59 => {
                pointers.insert(args[1], (args[0], args[1]));
            }
            // OpAccessChain and OpInBoundsAccessChain; the result can be the start of another.
            65 | 66 => {
                let (pointer, root) = pointers[&args[2]];
                pointers.insert(args[1], (args[0], root));
                let Type::Pointer(storage, mut inner) = types[&pointer].clone() else {
                    panic!("a chain from something that is no pointer");
                };
                for index in &args[3..] {
                    let known = constants.get(index);
                    inner = match &types[&inner] {
                        Type::Array(element) => {
                            // Private and Function.
                            if known.is_none() && matches!(storage, 6 | 7) {
                                let name = names.get(&root).filter(|name| !name.is_empty());
                                found.push(name.cloned().unwrap_or_else(|| format!("%{root}")));
                            }
                            *element
                        }
                        Type::Vector(element) => *element,
                        Type::Struct(members) => members[*known.unwrap() as usize],
                        Type::Pointer(..) => panic!("an index into a pointer"),
                    };
                }
            }
            _ => {}
        }
        at += count;
    }
    found.sort_unstable();
    found.dedup();
    found
}
