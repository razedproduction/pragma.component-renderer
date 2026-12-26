//! Struct layouts read from compiled SPIR-V, for the tests that compare them with the bytes the
//! Rust side writes.

use std::collections::{HashMap, HashSet};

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

/// A block of a function: where it goes on, and what decides that.
#[derive(Default)]
struct Block {
    next: Vec<u32>,
    decides: Option<u32>,
    unreachable: bool,
    // Operation, result and operands that are values.
    code: Vec<(u32, u32, Vec<u32>)>,
}

/// The functions with derivatives, or samples that take them by themselves, where only some of four
/// neighbouring pixels may come by, once for each of them: their value is undefined there. Whether they do is worked out from what
/// decides the way to them. What every pixel may have for its own is so: inputs without
/// `nointerpolation`, texels, derivatives, and all that is made from those.
#[allow(dead_code)]
pub fn torn_derivatives(spirv: &[u8]) -> Vec<String> {
    let words: Vec<u32> = spirv
        .as_chunks()
        .0
        .iter()
        .map(|w| u32::from_le_bytes(*w))
        .collect();
    let (mut names, mut own) = (HashMap::new(), HashSet::new());
    let mut flat = HashSet::new();
    // What a pointer points into.
    let mut roots: HashMap<u32, u32> = HashMap::new();
    let mut functions: Vec<(u32, Vec<(u32, Block)>)> = Vec::new();
    let mut at = 5;
    while at < words.len() {
        let (count, opcode) = ((words[at] >> 16) as usize, words[at] & 0xffff);
        let args = &words[at + 1..at + count];
        at += count;
        let block = functions
            .last_mut()
            .and_then(|(_, blocks)| blocks.last_mut());
        match (opcode, block) {
            (5, _) => {
                names.insert(args[0], text(&args[1..]));
            }
            // OpDecorate with Flat.
            (71, _) if args[1] == 14 => {
                flat.insert(args[0]);
            }
            (54, _) => functions.push((args[1], Vec::new())),
            // Who calls is not looked at.
            (55, _) => {
                own.insert(args[1]);
                roots.insert(args[1], args[1]);
            }
            (59, _) => {
                roots.insert(args[1], args[1]);
                if args[2] == 1 && !flat.contains(&args[1]) {
                    own.insert(args[1]);
                }
            }
            (248, _) => {
                let (_, blocks) = functions.last_mut().unwrap();
                blocks.push((args[0], Block::default()));
            }
            (249, Some((_, block))) => block.next = vec![args[0]],
            (250, Some((_, block))) => {
                (block.decides, block.next) = (Some(args[0]), args[1..3].to_vec());
            }
            // The selectors have 32 bits.
            (251, Some((_, block))) => {
                let cases = args[2..].chunks(2).map(|case| case[1]);
                block.next = std::iter::once(args[1]).chain(cases).collect();
                block.decides = Some(args[0]);
            }
            // OpKill as well: GPUs keep such a pixel for the derivatives of its neighbours.
            (252 | 255, Some((_, block))) => block.unreachable = true,
            (62, Some((_, block))) => block.code.push((62, args[0], vec![args[1]])),
            (_, Some((_, block))) if args.len() >= 2 && !matches!(opcode, 246 | 247 | 254) => {
                let of = match opcode {
                    // Numbers that are no values: an index, a mask, an instruction of a set.
                    12 => &args[4..],
                    61 | 81 => &args[2..3],
                    79 | 82 => &args[2..4],
                    _ => &args[2..],
                };
                if matches!(opcode, 65 | 66) {
                    roots.insert(args[1], *roots.get(&args[2]).unwrap_or(&args[2]));
                }
                block.code.push((opcode, args[1], of.to_vec()));
            }
            _ => {}
        }
    }

    // Blocks by their number, and for each those that every way from it comes by.
    let after: Vec<Vec<Vec<bool>>> = functions
        .iter()
        .map(|(_, blocks)| {
            let number: HashMap<_, _> = blocks.iter().map(|b| b.0).zip(0usize..).collect();
            let mut all = vec![vec![true; blocks.len()]; blocks.len()];
            let mut changed = true;
            while changed {
                changed = false;
                for (i, (_, block)) in blocks.iter().enumerate().rev() {
                    if block.unreachable {
                        continue;
                    }
                    let mut new = vec![!block.next.is_empty(); blocks.len()];
                    for next in &block.next {
                        for (new, one) in new.iter_mut().zip(&all[number[next]]) {
                            *new &= one;
                        }
                    }
                    new[i] = true;
                    changed |= new != all[i];
                    all[i] = new;
                }
            }
            all
        })
        .collect();

    // And those that some way from it comes by.
    let some: Vec<Vec<Vec<bool>>> = functions
        .iter()
        .map(|(_, blocks)| {
            let number: HashMap<_, _> = blocks.iter().map(|b| b.0).zip(0usize..).collect();
            (0..blocks.len())
                .map(|from| {
                    let (mut seen, mut left) = (vec![false; blocks.len()], vec![from]);
                    while let Some(at) = left.pop() {
                        if !std::mem::replace(&mut seen[at], true) {
                            left.extend(blocks[at].1.next.iter().map(|next| number[next]));
                        }
                    }
                    seen
                })
                .collect()
        })
        .collect();

    let mut takes = HashSet::new();
    let mut found = Vec::new();
    let mut torn: Vec<Vec<bool>> = functions.iter().map(|f| vec![false; f.1.len()]).collect();
    let mut before = (usize::MAX, 0, 0);
    loop {
        found.clear();
        for (f, (name, blocks)) in functions.iter().enumerate() {
            let (after, some, torn) = (&after[f], &some[f], &mut torn[f]);
            let number: HashMap<_, _> = blocks.iter().map(|b| b.0).zip(0usize..).collect();
            for (i, (_, block)) in blocks.iter().enumerate() {
                if torn[i] || block.decides.is_some_and(|value| own.contains(&value)) {
                    for next in &block.next {
                        for (to, _) in blocks.iter().enumerate() {
                            // It is on this way, and not on every way.
                            let next = number[next];
                            torn[to] |=
                                after[next][to] && some[next][to] && (to == i || !after[i][to]);
                        }
                    }
                }
            }
            for (i, (_, block)) in blocks.iter().enumerate() {
                for (opcode, result, of) in &block.code {
                    let mut is_own = of.iter().any(|value| own.contains(value));
                    match opcode {
                        // A store: into what it points to.
                        62 => {
                            if is_own || torn[i] || own.contains(result) {
                                own.insert(*roots.get(result).unwrap_or(result));
                            }
                            continue;
                        }
                        61 => is_own |= roots.get(&of[0]).is_some_and(|root| own.contains(root)),
                        // Value and block in turns: the way that was taken counts too.
                        245 => {
                            is_own |= of.chunks(2).any(|from| {
                                let from = number[&from[1]];
                                let decides = blocks[from].1.decides;
                                torn[from] || decides.is_some_and(|value| own.contains(&value))
                            });
                        }
                        // Samples, fetches and gathers.
                        87..=98 | 207..=215 => is_own = true,
                        // A call: what it gives and what it writes to.
                        57 => {
                            is_own = true;
                            own.extend(of[1..].iter().filter_map(|value| roots.get(value)));
                        }
                        _ => {}
                    }
                    if is_own {
                        own.insert(*result);
                    }
                    let derives = matches!(opcode, 87 | 89 | 91 | 93 | 105 | 207..=215)
                        || (*opcode == 57 && takes.contains(&of[0]));
                    if derives {
                        takes.insert(*name);
                        if torn[i] {
                            found.push(names.get(name).cloned().unwrap_or_default());
                        }
                    }
                }
            }
        }
        let marks = torn.iter().flatten().filter(|torn| **torn).count();
        let now = (own.len(), takes.len(), marks);
        if now == before {
            break;
        }
        before = now;
    }
    found.sort_unstable();
    found
}
