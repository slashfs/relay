pub fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(byte_at).collect()
}

pub fn byte_at(i: usize) -> u8 {
    (i % 251) as u8
}
