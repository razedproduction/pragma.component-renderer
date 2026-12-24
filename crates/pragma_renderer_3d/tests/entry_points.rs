//! What the compiled fragment entries of the lit shader read. A view without point and spot lights
//! must not pay for them (DECISIONS.md #88): a compiler that sees a branch or a shared input may put
//! the reads of one entry into another, which no picture shows.
#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

const LIT: &[u8] = include_bytes!("../shaders/compiled/pragma.lit.spv");

/// The instructions of a module: the code and the operands.
fn instructions(words: &[u32]) -> Vec<(u32, &[u32])> {
    let (mut all, mut at) = (Vec::new(), 5);
    while at < words.len() {
        let len = (words[at] >> 16) as usize;
        all.push((words[at] & 0xffff, &words[at + 1..at + len]));
        at += len;
    }
    all
}

#[test]
fn views_without_lights_read_nothing_for_them() {
    const ENTRY_POINT: u32 = 15;
    const DECORATE: u32 = 71;
    const BUILT_IN: u32 = 11;
    const FRAG_COORD: u32 = 15;
    const BINDING: u32 = 33;
    const GROUP: u32 = 34;
    let words: Vec<u32> = LIT
        .chunks(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    let all = instructions(&words);
    let decorated = |id: u32, what: u32, value: u32| {
        all.iter()
            .any(|(code, args)| *code == DECORATE && **args == [id, what, value])
    };
    // Whether an entry names the pixel, and whether it names a buffer of group 3.
    let reads = |name: &str| {
        let interface = all
            .iter()
            .find_map(|(code, args)| {
                let text: Vec<u8> = args
                    .get(2..)?
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect();
                let len = text.iter().position(|b| *b == 0)?;
                (*code == ENTRY_POINT && &text[..len] == name.as_bytes())
                    .then(|| &args[2 + len / 4 + 1..])
            })
            .unwrap();
        let any = |f: &dyn Fn(u32) -> bool| interface.iter().any(|id| f(*id));
        (
            any(&|id| decorated(id, BUILT_IN, FRAG_COORD)),
            any(&|id| decorated(id, GROUP, 3) && decorated(id, BINDING, 0)),
        )
    };
    assert_eq!(reads("fs"), (false, false));
    assert_eq!(reads("fs_ids"), (false, false));
    assert_eq!(reads("fs_lights"), (true, true));
    assert_eq!(reads("fs_lights_ids"), (true, true));
}
