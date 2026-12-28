//! Damaged copies of a good input, for tests of the parsers that read other people's files. The
//! same copies every run: a failure names the round that made it. (`fuzz/` covers the parsers of
//! the library crates; this program has no library a fuzzer could link.)

/// `rounds` copies of `good`, each with a few bytes changed, repeated, cut out or cut off.
pub fn mangled(good: &[u8], rounds: u32) -> impl Iterator<Item = (u32, Vec<u8>)> {
    (0..rounds).map(move |round| {
        let mut state = u64::from(round) ^ 0x9E37_79B9_7F4A_7C15;
        // xorshift64: any spread of positions and bytes will do.
        let mut next = move |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % u64::try_from(below.max(1)).unwrap_or(1)).unwrap_or(0)
        };
        let mut bytes = good.to_vec();
        for _ in 0..=next(4) {
            if bytes.is_empty() {
                break;
            }
            let at = next(bytes.len());
            let end = (at + 1 + next(24)).min(bytes.len());
            match next(5) {
                0 => bytes[at] = u8::try_from(next(256)).unwrap_or(0),
                1 => bytes[at] ^= 1 << next(8),
                2 => {
                    let copy = bytes[at..end].to_vec();
                    bytes.splice(at..at, copy);
                }
                3 => drop(bytes.drain(at..end)),
                _ => bytes.truncate(at),
            }
        }
        (round, bytes)
    })
}
