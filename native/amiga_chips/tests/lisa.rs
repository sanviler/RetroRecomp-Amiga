//! What the published hardware description says of the Amiga 1200's Lisa, on single lines. The comparison with vAmiga is check/aga_lisa.cpp.
use rr_amiga_chipset::denise::NO_REGISTER;
use rr_amiga_chipset::lisa::Lisa;

const CLOCKS: u16 = 227;
const BANK_LOW: u16 = 0x0200;

/// A Lisa with a window from $81 to $1C1 and the registers given.
fn lisa(registers: &[(u16, u16)]) -> Lisa {
    let mut lisa = Lisa::new();
    let mut start = vec![(0x08e, 0x2c81), (0x090, 0x2cc1), (0x10c, 0), (0x1fc, 0)];
    start.extend(registers);
    line(&mut lisa, &start);
    lisa
}

/// One line: a register every two clocks from $10 on; the first super high resolution pixel of each low resolution one.
fn line(lisa: &mut Lisa, registers: &[(u16, u16)]) -> Vec<u32> {
    let wide: Vec<_> = registers
        .iter()
        .map(|&(register, value)| (register, (value as u64) << 48))
        .collect();
    fetched(lisa, &wide)
}

fn fetched(lisa: &mut Lisa, words: &[(u16, u64)]) -> Vec<u32> {
    let mut row = Vec::new();
    for h in 0..CLOCKS {
        let n = h.wrapping_sub(0x10) as usize;
        let (register, value) = if n % 2 == 0 && n / 2 < words.len() {
            words[n / 2]
        } else {
            (NO_REGISTER, 0)
        };
        let pixels = lisa.clock(h, register, value);
        row.extend([pixels[0], pixels[4]]);
    }
    row
}

/// The colours one after the other, each once.
fn runs(row: &[u32]) -> Vec<(u32, usize)> {
    let mut runs: Vec<(u32, usize)> = Vec::new();
    for &colour in row {
        match runs.last_mut() {
            Some((same, count)) if *same == colour => *count += 1,
            _ => runs.push((colour, 1)),
        }
    }
    runs
}

/// Words for planes 8 to 1, at the end of the empty clocks so that they show inside the window.
fn planes(words: [u64; 8]) -> Vec<(u16, u64)> {
    let mut all = vec![(NO_REGISTER, 0); 34];
    all.extend((0..8).rev().map(|n| (0x110 + 2 * n as u16, words[n])));
    all
}

#[test]
fn a_colour_has_twenty_four_bits_in_two_writes() {
    let mut lisa = lisa(&[(0x106, 0), (0x180, 0x123)]);
    assert_eq!(
        line(&mut lisa, &[])[100],
        0x112233,
        "the first write sets both halves"
    );
    line(&mut lisa, &[(0x106, BANK_LOW), (0x180, 0xabc)]);
    assert_eq!(
        line(&mut lisa, &[])[100],
        0x1a2b3c,
        "with LOCT only the low halves"
    );
}

#[test]
fn eight_planes_choose_among_256_colours() {
    // Colour 255: bank 7, register 31. Colour 200: bank 6, register 8.
    let mut lisa = lisa(&[
        (0x100, 0x0211),
        (0x106, 7 << 13),
        (0x1be, 0xf00),
        (0x106, 6 << 13),
        (0x190, 0x0f0),
    ]);
    let words = std::array::from_fn(|n| 0xff << 56 | (200u64 >> n & 1) * (0xff << 48));
    let row = fetched(&mut lisa, &planes(words));
    assert_eq!(
        runs(&row),
        [
            (0, runs(&row)[0].1),
            (0xff0000, 8),
            (0x00ff00, 8),
            (0, runs(&row)[3].1)
        ]
    );
}

#[test]
fn hold_and_modify_with_eight_planes_changes_six_bits() {
    let mut lisa = lisa(&[(0x100, 0x0a11), (0x106, 0), (0x182, 0xfff)]);
    // Planes 1 and 2 say what: 0 a colour, 1 blue, 2 red, 3 green. Planes 3 to 8 are the value.
    let pixels: [u8; 4] = [1 << 2, 1 | 0x10 << 2, 2 | 0x20 << 2, 3 | 0x08 << 2];
    let words = std::array::from_fn(|n| {
        pixels
            .iter()
            .enumerate()
            .map(|(at, p)| (*p as u64 >> n & 1) << (63 - at))
            .sum()
    });
    let row = fetched(&mut lisa, &planes(words));
    let shown: Vec<_> = runs(&row).iter().map(|run| run.0).skip(1).take(4).collect();
    assert_eq!(shown, [0xffffff, 0xffff43, 0x83ff43, 0x832343]);
}

#[test]
fn a_fetch_of_64_bits_shows_64_pixels() {
    let mut lisa = lisa(&[(0x100, 0x1201), (0x1fc, 3), (0x182, 0xfff)]);
    let mut words = [0; 8];
    words[0] = u64::MAX;
    assert_eq!(runs(&fetched(&mut lisa, &planes(words)))[1], (0xffffff, 64));
}
