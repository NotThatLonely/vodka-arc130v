//! BC7: how much each texel of a block covers.

/// The second half of a block in two parts, one bit a texel, by the number of the division.
const PARTS: [u16; 64] = [
    0xcccc, 0x8888, 0xeeee, 0xecc8, 0xc880, 0xfeec, 0xfec8, 0xec80, 0xc800, 0xffec, 0xfe80, 0xe800, 0xffe8, 0xff00, 0xfff0, 0xf000,
    0xf710, 0x008e, 0x7100, 0x08ce, 0x008c, 0x7310, 0x3100, 0x8cce, 0x088c, 0x3110, 0x6666, 0x366c, 0x17e8, 0x0ff0, 0x718e, 0x399c,
    0xaaaa, 0xf0f0, 0x5a5a, 0x33cc, 0x3c3c, 0x55aa, 0x9696, 0xa55a, 0x73ce, 0x13c8, 0x324c, 0x3bdc, 0x6996, 0xc33c, 0x9966, 0x0660,
    0x0272, 0x04e4, 0x4e40, 0x2720, 0xc936, 0x936c, 0x39c6, 0x639c, 0x9336, 0x9cc6, 0x817e, 0xe718, 0xccf0, 0x0fcc, 0x7744, 0xee22,
];
/// The texel of that half whose index has one bit less.
const FIRST: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8, 2, 2, 8, 8, 2, 2, //
    15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2, 2, 15, 15, 15, 15, 15, 2, 2, 15,
];

fn between(ends: [u32; 2], index: u32, bits: u32) -> u8 {
    let weight = match bits {
        2 => [0, 21, 43, 64][index as usize],
        3 => [0, 9, 18, 27, 37, 46, 55, 64][index as usize],
        _ => [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64][index as usize],
    };
    (((64 - weight) * ends[0] + weight * ends[1] + 32) >> 6) as u8
}

/// The alpha of a block's texels, row after row.
pub fn alpha(block: &[u8; 16]) -> [u8; 16] {
    let bits = u128::from_le_bytes(*block);
    let mode = bits.trailing_zeros();
    let mut at = mode + 1;
    let mut take = |n: u32| {
        let value = (bits >> at) as u32 & ((1 << n) - 1);
        at += n;
        value
    };
    // A number of so many bits, as one of eight.
    let wide = |value: u32, bits: u32| value << (8 - bits) | value >> (2 * bits - 8);
    let indices = |take: &mut dyn FnMut(u32) -> u32, bits: u32, first: u32| -> [u32; 16] {
        std::array::from_fn(|i| take(bits - u32::from(i == 0 || i as u32 == first)))
    };
    const ONE: u32 = 16;
    match mode {
        4 | 5 => {
            let turned = take(2);
            let (swapped, colour, own) = if mode == 4 { (take(1), 5, 6) } else { (0, 7, 8) };
            let mut ends: [[u32; 2]; 4] = std::array::from_fn(|n| {
                let bits = if n < 3 { colour } else { own };
                [(); 2].map(|()| wide(take(bits), bits))
            });
            let first = (indices(&mut take, 2, ONE), 2);
            let bits = if mode == 4 { 3 } else { 2 };
            let second = (indices(&mut take, bits, ONE), bits);
            // (The channel that changed places with alpha has the colours' indices.)
            let of_colour = turned != 0;
            if of_colour {
                ends.swap(3, turned as usize - 1);
            }
            let (index, bits) = if of_colour == (swapped == 1) { second } else { first };
            index.map(|i| between(ends[3], i, bits))
        }
        6 => {
            take(3 * 14);
            let mut ends = [take(7), take(7)];
            ends = ends.map(|end| end << 1 | take(1));
            indices(&mut take, 4, ONE).map(|i| between(ends, i, 4))
        }
        7 => {
            let part = take(6) as usize;
            take(3 * 20);
            let ends = [take(5), take(5), take(5), take(5)].map(|end| wide(end << 1 | take(1), 6));
            let index = indices(&mut take, 2, u32::from(FIRST[part]));
            std::array::from_fn(|i| {
                let half = usize::from(PARTS[part] >> i & 1);
                between([ends[2 * half], ends[2 * half + 1]], index[i], 2)
            })
        }
        // The other modes have none. (Nor is there a ninth: such a block is nothing at all.)
        0..=3 => [255; 16],
        _ => [0; 16],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block of these fields, each a value and its bits, the lowest first.
    fn block(fields: &[(u128, u32)]) -> [u8; 16] {
        let (mut bits, mut at) = (0, 0);
        for &(value, n) in fields {
            bits |= value << at;
            at += n;
        }
        assert_eq!(at, 128);
        bits.to_le_bytes()
    }

    #[test]
    fn every_mode_says_how_much_its_texels_cover() {
        assert_eq!(alpha(&[1; 16]), [255; 16]);
        assert_eq!(alpha(&[0; 16]), [0; 16]);
        // Mode 5: from 0 to 255, the last texel at the far end.
        let plain = block(&[(32, 6), (0, 2), (0, 42), (0, 8), (255, 8), (0, 31), (3 << 29, 31)]);
        assert_eq!(alpha(&plain)[14..], [0, 255]);
        // The same with red in alpha's place.
        let turned = block(&[(32, 6), (1, 2), (0, 7), (127, 7), (0, 28), (9, 8), (9, 8), (3 << 29, 31), (0, 31)]);
        assert_eq!(alpha(&turned)[14..], [0, 255]);
        // Mode 4: the indices of three bits are alpha's, or the colours'.
        let long = |swapped| block(&[(16, 5), (0, 2), (swapped, 1), (0, 30), (0, 6), (63, 6), (3 << 29, 31), (1 << 44, 47)]);
        assert_eq!(alpha(&long(0))[15], 36);
        assert_eq!(alpha(&long(1))[15], 255);
        // Mode 6: seven bits and one more.
        let fine = block(&[(64, 7), (0, 42), (0, 7), (127, 7), (0, 1), (1, 1), (15 << 59, 63)]);
        assert_eq!(alpha(&fine)[14..], [0, 255]);
        // Mode 7: the right half of the block (division 0) has ends of its own.
        let halves = block(&[(128, 8), (0, 6), (0, 60), (0, 5), (0, 5), (31, 5), (31, 5), (0b1100, 4), (0, 30)]);
        assert_eq!(alpha(&halves), [0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255]);
    }
}
