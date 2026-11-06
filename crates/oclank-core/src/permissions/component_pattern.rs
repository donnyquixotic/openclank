//! Byte wildcard comparison shared by anchored path predicates with distinct path semantics.

pub(super) fn component_matches(pattern: &[u8], component: &[u8], storage: &mut [bool]) -> bool {
    let states = &mut storage[..=pattern.len()];
    states.fill(false);
    states[0] = true;
    for (index, byte) in pattern.iter().enumerate() {
        states[index + 1] = states[index] && *byte == b'*';
    }
    for byte in component {
        let mut previous = states[0];
        states[0] = false;
        for (index, token) in pattern.iter().enumerate() {
            let old = states[index + 1];
            states[index + 1] = if *token == b'*' {
                old || states[index]
            } else {
                previous && (*token == b'?' || token == byte)
            };
            previous = old;
        }
    }
    states[pattern.len()]
}
