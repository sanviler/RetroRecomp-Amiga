//! Lisa (AGA, the Amiga 1200's Denise): the words Alice fetches and the colours become pixels.
//!
//! Original code (MIT), written from the published hardware description (wide parallel to serial converters, extended scroll and sprite
//! positions, the 256 colours of 24 bits and their banks, HAM8, the sprite resolutions) and settled by observing vAmiga's and
//! Amiberry's Lisa from outside (register writes and fetched words in, pixels out).
//!
//! `clock` draws one colour clock: eight super high resolution pixels. It listens to the chips' register bus, like the chip.

use crate::agnus::{Bus, Owner};

/// Super high resolution pixels of a colour clock.
pub const PIXELS: usize = 8;
/// The same, of a low resolution pixel.
const LOW: usize = 4;
/// The eight bits of a byte in a byte each, the highest bit first (lowest byte).
const SPREAD: [u64; 256] = {
    let mut table = [0; 256];
    let mut n = 0;
    while n < 256 {
        let mut bit = 0;
        while bit < 8 {
            table[n] |= (n as u64 >> (7 - bit) & 1) << (8 * bit);
            bit += 1;
        }
        n += 1;
    }
    table
};

/// The colour clock a line of the picture begins with (horizontal blanking).
const LINE: u16 = 0x12;
const HAM: u16 = 0x0800;
const DUAL: u16 = 0x0400;
const HIRES: u16 = 0x8000;
const SHRES: u16 = 0x0040;
const ENHANCED: u16 = 0x0001;
const BORDER_BLANK: u16 = 0x0020;
const BORDER_SPRITES: u16 = 0x0002;
const LOW_NIBBLES: u16 = 0x0200;
const KILL_HALF: u16 = 0x0200;
/// Not a register: BPLCON0 again, for the resolution of new words.
const RESOLUTION: u16 = 0x1100;

/// Not a register: BPLCON2 again, for half-brite.
const HALVES: u16 = 0x1104;

/// Where playfield 2's colours begin (BPLCON3's PF2OF).
const SECOND: [u8; 8] = [0, 2, 4, 8, 16, 32, 64, 128];

/// One sprite's registers and serial converters. The words are left aligned.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Sprite {
    /// In super high resolution pixels.
    start: u16,
    attached: bool,
    data: [u64; 2],
    armed: bool,
    shift: [u64; 2],
    /// The pixel now shown, and how long it still is.
    pixel: u8,
    left: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Pending {
    /// In low resolution pixels, like `now`.
    at: u64,
    register: u16,
    value: u64,
}

/// The converters of the odd or the even planes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Converters {
    /// The latched words wait for the scroll comparator.
    ready: bool,
    /// Super high resolution pixels a bit lasts.
    size: u8,
    /// Until the next bit.
    left: u8,
    /// The bits now shown.
    planes: u8,
    /// Some bits are left.
    busy: bool,
    /// Up to eight of them ahead, a byte with a bit per plane each, the next one lowest.
    ahead: u64,
    held: u8,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Lisa {
    now: u64,
    /// The horizontal position, in low resolution pixels.
    x: u16,
    /// BPLCON0 to BPLCON4.
    con: [u16; 5],
    /// BPLCON0's resolution for new words: super high resolution pixels a bit lasts.
    size: u8,
    /// BPLCON0 as the colour decoder sees it: at once, before the converters do.
    mode: u16,
    /// BPLCON3 as the colour registers and the border see it: at once.
    bank: u16,
    /// BPLCON2, for half-brite: earlier than for the priorities.
    half: u16,
    fmode: u16,
    diw: [u16; 3],
    /// In super high resolution pixels.
    window: [u16; 2],
    window_open: bool,
    /// BPL1DAT was written in this line: before that everything is border.
    planes_seen: bool,
    /// It was just written: super high resolution pixels until that counts.
    planes_come: u8,
    data: [u64; 8],
    /// All the words as they were when BPL1DAT was written.
    latch: [u64; 8],
    shift: [u64; 8],
    /// Odd planes, even planes.
    set: [Converters; 2],
    colour: [u32; 256],
    /// Colour registers written in this colour clock: entry, bits kept, bits new.
    paint: [(u8, u32, u32); 2],
    paints: usize,
    /// The colour a hold-and-modify pixel changes.
    hold: u32,
    sprite: [Sprite; 8],
    /// The sprites, one bit each, that are armed or have pixels left.
    busy: u8,
    pending: [Pending; 16],
    waiting: usize,
    clxcon: [u16; 2],
    clxdat: u16,
    /// For the check against vAmiga only, zero otherwise: where its Lisa and Amiberry's differ, do as vAmiga. Bit 0: a HAM6 component gets
    /// zeros below its four bits (Amiberry, and we: the same four bits again).
    /// Bit 1: under HAM, BPLCON4 changes the bits that modify and not the control bits.
    /// Bit 2: in dual playfield a clear pixel is colour 0 whatever BPLCON4 says. Bit 3: half-brite, colours 32 to 63
    /// only, in dual playfield and for sprites too.
    /// Bit 4: a sprite begins on a multiple of its pixels' size, and of two (Amiberry: anywhere).
    /// Bit 5: BPLCON1's two finest bits do nothing.
    /// Bit 6: a sprite that begins before its words of the line have come shows them all the same (Amiberry, and we: the words of the line
    /// before).
    /// Bit 7: the planes end where the horizontal counter starts again, eight low resolution pixels before the line's end (nearly always so).
    pub habits: u8,
}

impl Default for Lisa {
    fn default() -> Self {
        Self::new()
    }
}

impl Lisa {
    pub fn new() -> Self {
        Self {
            now: 0,
            x: 0,
            con: [0, 0, 0, 0x0c00, 0x0011],
            size: 4,
            mode: 0,
            bank: 0x0c00,
            half: 0,
            fmode: 0,
            diw: [0; 3],
            window: [0; 2],
            window_open: false,
            planes_seen: false,
            planes_come: 0,
            data: [0; 8],
            latch: [0; 8],
            shift: [0; 8],
            set: [Converters::default(); 2],
            colour: [0; 256],
            paint: [(0, 0, 0); 2],
            paints: 0,
            hold: 0,
            sprite: [Sprite::default(); 8],
            busy: 0,
            pending: [Pending::default(); 16],
            waiting: 0,
            clxcon: [0; 2],
            clxdat: 0,
            habits: 0,
        }
    }

    /// One colour clock, `h` in the line: the register on the bus, its words (left aligned), and the pixels ($00RRGGBB) that come out.
    pub fn clock(&mut self, h: u16, register: u16, words: u64) -> [u32; PIXELS] {
        // The counter goes from $1C7 to 2: the first colour clock of a line still belongs to the line before.
        self.x = if h == 0 { 0x1c6 } else { 2 * h };
        self.write_words(register, words);
        if h == LINE {
            self.planes_seen = false;
        }
        let mut out = [0; PIXELS];
        for low in out.chunks_exact_mut(LOW) {
            if self.waiting > 0 {
                self.apply_pending();
            }
            self.low_resolution_pixel(low);
            self.x += 1;
            self.now += 1;
        }
        out
    }

    /// A register write by the CPU, in the present colour clock.
    pub fn write(&mut self, register: u16, value: u16) {
        self.write_words(register, self.widen(register, value));
    }

    /// The 64 bits of a colour clock's bus: a fetch brings its words, the Copper writes one.
    pub fn words(&self, bus: &Bus) -> u64 {
        if bus.owner == Owner::Copper as u8 {
            return self.widen(bus.register, bus.data);
        }
        bus.more
            .iter()
            .fold(bus.data as u64, |all, &word| all << 16 | word as u64)
    }

    /// One word written by the CPU or the Copper to a data register that FMODE has made wider (observed on Amiberry): the 32-bit bus carries it
    /// twice, and in page mode the first word is missed.
    pub fn widen(&self, register: u16, value: u16) -> u64 {
        let mode = match register {
            0x110..=0x11e => self.fmode,
            0x140..=0x17e if register & 4 != 0 => self.fmode >> 2,
            _ => 0,
        };
        value as u64
            * match mode & 3 {
                0 => 1 << 48,
                1 => 0x0001_0001_0000_0000,
                2 => 1 << 32,
                _ => 0x0001_0001_0001,
            }
    }

    /// A colour counts two super high resolution pixels later; the delays of the others are in low resolution pixels.
    fn write_words(&mut self, register: u16, words: u64) {
        let delay = match register {
            0x100 => {
                self.mode = (words >> 48) as u16;
                self.later(RESOLUTION, words, 9);
                3
            }
            0x110 => {
                if !self.planes_seen && self.planes_come == 0 {
                    self.planes_come = 7;
                }
                3
            }
            0x102 | 0x112..=0x11e => 3,
            0x104 | 0x106 => 4,
            0x10c => 2,
            0x08e | 0x090 | 0x1e4 => 2,
            0x140..=0x17e if register & 4 == 0 => 3,
            0x140..=0x17e => 2,
            _ => 0,
        };
        if register == 0x104 {
            self.later(HALVES, words, 1);
        }
        if register == 0x106 {
            self.bank = (words >> 48) as u16;
        }
        if delay == 0 {
            self.apply(register, words);
        } else {
            self.later(register, words, delay);
        }
    }

    fn later(&mut self, register: u16, value: u64, delay: u64) {
        if self.waiting < self.pending.len() {
            self.pending[self.waiting] = Pending {
                at: self.now + delay,
                register,
                value,
            };
            self.waiting += 1;
        }
    }

    fn apply_pending(&mut self) {
        let mut kept = 0;
        for n in 0..self.waiting {
            let change = self.pending[n];
            if change.at <= self.now {
                self.apply(change.register, change.value);
            } else {
                self.pending[kept] = change;
                kept += 1;
            }
        }
        self.waiting = kept;
    }

    fn apply(&mut self, register: u16, words: u64) {
        let value = (words >> 48) as u16;
        match register {
            0x08e | 0x090 | 0x1e4 => {
                match register {
                    0x08e => {
                        self.diw[0] = value;
                        self.diw[2] = 0;
                    }
                    0x090 => {
                        self.diw[1] = value;
                        self.diw[2] = 0;
                    }
                    _ => self.diw[2] = value | 0x8000,
                }
                let high = if self.diw[2] == 0 {
                    0x2000
                } else {
                    self.diw[2]
                };
                self.window = [
                    (self.diw[0] & 0xff | high << 3 & 0x100) << 2 | high >> 3 & 3,
                    (self.diw[1] & 0xff | high >> 5 & 0x100) << 2 | high >> 11 & 3,
                ];
            }
            0x098 => self.clxcon = [value, 0],
            0x10e => self.clxcon[1] = value,
            0x100 | 0x102 | 0x104 | 0x106 => self.con[(register as usize - 0x100) / 2] = value,
            0x10c => self.con[4] = value,
            0x1fc => self.fmode = value,
            HALVES => self.half = value,
            RESOLUTION => {
                self.size = if value & SHRES != 0 {
                    1
                } else if value & HIRES != 0 {
                    2
                } else {
                    4
                }
            }
            0x110..=0x11e => {
                self.data[(register as usize - 0x110) / 2] = words;
                if register == 0x110 {
                    self.latch = self.data;
                    self.set[0].ready = true;
                    self.set[1].ready = true;
                }
            }
            0x140..=0x17e => {
                let n = (register as usize - 0x140) / 8;
                let sprite = &mut self.sprite[n];
                match register & 6 {
                    0 => sprite.start = sprite.start & 7 | (value & 0xff) << 3,
                    2 => {
                        sprite.start = sprite.start & 0x7f8
                            | (value & 1) << 2
                            | value >> 3 & 2
                            | value >> 3 & 1;
                        sprite.attached = value & 0x80 != 0;
                        sprite.armed = false;
                    }
                    4 => {
                        sprite.data[0] = words;
                        sprite.armed = true;
                        self.busy |= 1 << n;
                    }
                    _ => sprite.data[1] = words,
                }
                // The clocks in which Alice's own fetches arrive.
                let fetched = self.x == 0x2c + 8 * n as u16 + 2 * (register & 2);
                if self.habits & 64 != 0 && register & 4 != 0 && fetched {
                    self.begun_already(n);
                }
            }
            0x180..=0x1be => {
                let entry = (self.bank >> 13) as u8 * 32 + (register as usize - 0x180) as u8 / 2;
                let value = value as u32;
                let nibbles = (value & 0xf00) << 8 | (value & 0x0f0) << 4 | value & 0x00f;
                let change = if self.bank & LOW_NIBBLES != 0 {
                    (entry, 0xf0f0f0, nibbles)
                } else {
                    (entry, 0, nibbles * 0x11)
                };
                if self.paints == self.paint.len() {
                    self.repaint();
                }
                self.paint[self.paints] = change;
                self.paints += 1;
            }
            _ => {}
        }
    }

    fn repaint(&mut self) {
        for (entry, kept, new) in &self.paint[..self.paints] {
            let colour = &mut self.colour[*entry as usize];
            *colour = *colour & kept | new;
        }
        self.paints = 0;
    }

    /// The planes BPLCON0 asks for, whatever the fetches can give.
    fn count(con0: u16) -> usize {
        ((con0 >> 12 & 7 | con0 >> 1 & 8) as usize).min(8)
    }

    /// The scroll of the odd or the even planes, in super high resolution pixels.
    fn scroll(&self, set: usize) -> u16 {
        let half = self.con[1] >> (4 * set);
        let fine = if self.habits & 32 != 0 {
            0
        } else {
            half >> 8 & 3
        };
        (half & 15) << 2 | fine | (half >> 10 & 3) << 6
    }

    /// The scroll comparators load the converters, in this low resolution pixel or none.
    fn load(&mut self, at: u16) {
        let words = [1, 2, 2, 4][(self.fmode & 3) as usize];
        let mask = 16 * words * self.size as u16 - 1;
        for set in 0..2 {
            if self.set[set].ready && (at ^ self.scroll(set)) & mask == 0 {
                let count = Self::count(self.con[0]);
                let mut any = 0;
                for n in (set..8).step_by(2) {
                    self.shift[n] = if n < count { self.latch[n] } else { 0 };
                    any |= self.shift[n];
                }
                self.set[set] = Converters {
                    ready: false,
                    size: self.size,
                    left: 0,
                    planes: 0,
                    busy: any != 0,
                    ahead: 0,
                    held: 0,
                };
            }
        }
    }

    /// The next bits of the converters.
    fn bits(&mut self) -> u8 {
        let mut planes = 0;
        for set in 0..2 {
            let c = &mut self.set[set];
            if c.left == 0 {
                c.left = c.size;
                c.planes = 0;
                if c.busy {
                    if c.held == 0 {
                        c.held = 8;
                        for n in (set..8).step_by(2) {
                            c.ahead |= SPREAD[(self.shift[n] >> 56) as usize] << n;
                            self.shift[n] <<= 8;
                        }
                    }
                    c.planes = c.ahead as u8;
                    c.ahead >>= 8;
                    c.held -= 1;
                    c.busy = c.ahead != 0 || (set..8).step_by(2).any(|n| self.shift[n] != 0);
                }
            }
            c.left = c.left.wrapping_sub(1);
            planes |= c.planes;
        }
        planes
    }

    /// The first pixel inside the display window and the first after it, in super high resolution, as DIWSTRT, DIWSTOP and DIWHIGH name them.
    pub fn window(&self) -> [u16; 2] {
        self.window
    }

    fn low_resolution_pixel(&mut self, out: &mut [u32]) {
        let left = 4 * self.x;
        let drawing = if self.busy != 0 {
            self.sprites_drawing(left.wrapping_sub(4))
        } else {
            0
        };
        if drawing == 0 && self.quiet(left) {
            return self.quiet_pixel(out);
        }
        for (sub, pixel) in out.iter_mut().enumerate() {
            let at = left + sub as u16;
            if sub == 2 && self.paints != 0 {
                self.repaint();
            }
            if self.planes_come != 0 {
                self.planes_come -= 1;
                self.planes_seen |= self.planes_come == 0;
            }
            if at == self.window[0] {
                self.window_open = true;
            }
            if at == self.window[1] {
                self.window_open = false;
            }
            if self.set[0].ready || self.set[1].ready {
                self.load(at.wrapping_sub(4));
            }
            let planes = self.bits();
            let sprites = if drawing != 0 {
                self.sprite_pixels(at.wrapping_sub(4), drawing)
            } else {
                0
            };
            *pixel = self.colour_of(planes, sprites);
            if self.planes_seen {
                self.collide(planes, sprites);
            }
        }
    }

    /// The sprites that show something in the low resolution pixel from `from` on, or begin in it: the others only wait.
    fn sprites_drawing(&mut self, from: u16) -> u8 {
        let grid = self.sprite_grid(self.sprite_size());
        let mut drawing = 0;
        let mut left = self.busy;
        while left != 0 {
            let n = left.trailing_zeros() as usize;
            left &= left - 1;
            let sprite = &self.sprite[n];
            let begins = sprite.armed && (sprite.start & grid).wrapping_sub(from) < LOW as u16;
            if begins || sprite.pixel != 0 || sprite.shift != [0; 2] {
                drawing |= 1 << n;
            } else if !sprite.armed {
                self.busy &= !(1 << n);
            }
        }
        drawing
    }

    /// In this low resolution pixel, that begins at `left`, nothing can change but the bits of the planes.
    fn quiet(&self, left: u16) -> bool {
        let inside = |edge: u16| edge.wrapping_sub(left) < LOW as u16;
        self.paints == 0
            && self.planes_come == 0
            && !(self.set[0].ready || self.set[1].ready)
            && !inside(self.window[0])
            && !inside(self.window[1])
    }

    /// The same pixels as the general way, for less work: a colour is only looked up when the bits change.
    fn quiet_pixel(&mut self, out: &mut [u32]) {
        // Converters that have run out stay as they are: a bit lasts 1, 2 or 4 super high resolution pixels.
        if self.set.iter().all(|c| !c.busy && c.planes == 0) {
            out.fill(self.colour_of(0, 0));
            if self.planes_seen {
                self.collide(0, 0);
            }
            return;
        }
        let mut shown = None;
        for pixel in out {
            let planes = self.bits();
            let colour = match shown {
                Some((same, colour)) if same == planes => colour,
                _ => {
                    if self.planes_seen {
                        self.collide(planes, 0);
                    }
                    self.colour_of(planes, 0)
                }
            };
            shown = Some((planes, colour));
            *pixel = colour;
        }
    }

    /// The sprite's new words, as if they had been there when it began in this line. See `habits`.
    fn begun_already(&mut self, n: usize) {
        let size = self.sprite_size();
        let start = self.sprite[n].start & self.sprite_grid(size);
        let sprite = &mut self.sprite[n];
        let next = (4 * self.x).wrapping_sub(4);
        if !sprite.armed || next <= start || next >= start + 64 * size as u16 {
            return;
        }
        let begun = next - start;
        for (shift, data) in sprite.shift.iter_mut().zip(sprite.data) {
            *shift = data << (begun / size as u16);
        }
        sprite.pixel = (sprite.shift[0] >> 63) as u8 | (sprite.shift[1] >> 63) as u8 * 2;
        sprite.shift[0] <<= 1;
        sprite.shift[1] <<= 1;
        sprite.left = size - (begun % size as u16) as u8;
    }

    /// A sprite's pixel in super high resolution ones.
    fn sprite_size(&self) -> u8 {
        match self.con[3] >> 6 & 3 {
            0 if self.con[0] & SHRES != 0 => 2,
            0 | 1 => 4,
            2 => 2,
            _ => 1,
        }
    }

    /// The bits of a sprite's start that count.
    fn sprite_grid(&self, size: u8) -> u16 {
        if self.habits & 16 != 0 {
            !(size.max(2) as u16 - 1)
        } else {
            !0
        }
    }

    /// The pixels of the eight sprites, two bits each.
    fn sprite_pixels(&mut self, at: u16, drawing: u8) -> u16 {
        let size = self.sprite_size();
        let grid = self.sprite_grid(size);
        let mut pixels = 0;
        let mut left = drawing;
        while left != 0 {
            let n = left.trailing_zeros() as usize;
            left &= left - 1;
            let sprite = &mut self.sprite[n];
            if sprite.armed && at == sprite.start & grid {
                sprite.shift = sprite.data;
                sprite.left = 0;
            }
            if sprite.left == 0 {
                sprite.pixel = (sprite.shift[0] >> 63) as u8 | (sprite.shift[1] >> 63) as u8 * 2;
                sprite.shift[0] <<= 1;
                sprite.shift[1] <<= 1;
                sprite.left = size;
            }
            sprite.left -= 1;
            pixels |= (sprite.pixel as u16) << (2 * n);
            if !sprite.armed && sprite.shift == [0; 2] && sprite.left == 0 {
                sprite.pixel = 0;
                self.busy &= !(1 << n);
            }
        }
        pixels
    }

    /// CLXDAT, which reading clears.
    pub fn collisions(&mut self) -> u16 {
        std::mem::take(&mut self.clxdat) | 0x8000
    }

    /// CLXCON and CLXCON2 (planes that count and the bits they must show, odd sprites that count) and CLXDAT.
    fn collide(&mut self, planes: u8, sprites: u16) {
        let shown = self.window_open;
        let counts = (self.clxcon[0] >> 6 & 0x3f | self.clxcon[1] & 0xc0) as u8;
        let bits = (self.clxcon[0] & 0x3f | self.clxcon[1] << 6 & 0xc0) as u8;
        let wrong = (planes ^ bits) & counts;
        let (odd, even) = (shown && wrong & 0x55 == 0, shown && wrong & 0xaa == 0);
        let mut pairs = 0;
        if sprites != 0 {
            for pair in 0..4 {
                let mask = if self.clxcon[0] >> (12 + pair) & 1 != 0 {
                    15
                } else {
                    3
                };
                pairs |= u16::from(sprites >> (4 * pair) & mask != 0) << pair;
            }
        }
        let mut seen = u16::from(odd && even);
        if odd && (even || self.mode & DUAL != 0) {
            seen |= pairs << 1;
        }
        if even {
            seen |= pairs << 5;
        }
        if pairs != 0 {
            for (bit, both) in [3, 5, 9, 6, 10, 12].into_iter().enumerate() {
                seen |= u16::from(pairs & both == both) << (9 + bit);
            }
        }
        self.clxdat |= seen;
    }

    fn colour_of(&mut self, planes: u8, sprites: u16) -> u32 {
        let enhanced = self.mode & ENHANCED != 0;
        let con3 = self.con[3];
        // The counter starts again before the line's end: vAmiga has no more of the planes there, Amiberry goes on (seen in Pinball Illusions).
        let planes = if self.habits & 128 != 0 && (3..16).contains(&self.x) {
            0
        } else {
            planes
        };
        if !self.window_open || !self.planes_seen {
            self.hold = self.colour[0];
            let con3 = self.bank;
            if enhanced && con3 & (BORDER_SPRITES | BORDER_BLANK) == BORDER_SPRITES && sprites != 0
            {
                if let Some(colour) = self.sprite_colour(sprites, 8) {
                    return colour;
                }
            }
            return if enhanced && con3 & BORDER_BLANK != 0 {
                0
            } else {
                self.hold
            };
        }
        let con0 = self.mode;
        let con2 = self.con[2];
        let (first, second) = (con2 & 7, con2 >> 3 & 7);
        let other = (self.con[4] >> 8) as u8;
        // The colour of the playfields, and how many pairs of sprites go before the one in front.
        let (index, behind) = if con0 & DUAL != 0 {
            let four = |p: u8| p & 1 | p >> 1 & 2 | p >> 2 & 4 | p >> 3 & 8;
            let (one, two) = (four(planes), four(planes >> 1));
            if two != 0 && (one == 0 || con2 & 0x40 != 0) {
                (two.wrapping_add(SECOND[(con3 >> 10 & 7) as usize]), second)
            } else if one != 0 {
                (one, first)
            } else {
                (0, 8)
            }
        } else {
            (planes, if planes != 0 { second } else { 8 })
        };
        let count = Self::count(con0);
        // Both playfields clear: colour 0 on vAmiga, BPLCON4 all the same on Amiberry.
        let seen = if self.habits & 4 != 0 && con0 & DUAL != 0 && index == 0 {
            0
        } else {
            index ^ other
        };
        let colour = if con0 & (HAM | DUAL) == HAM {
            // Observed on Amiberry: BPLCON4 changes the two control bits and the number of a colour, not the bits that modify.
            let (control, bits) = if self.habits & 2 != 0 {
                (planes, seen)
            } else {
                (seen, planes)
            };
            if count >= 7 {
                let value = bits as u32 & 0xfc;
                self.hold = match control & 3 {
                    0 => self.colour[(seen >> 2) as usize],
                    1 => self.hold & 0xffff03 | value,
                    2 => self.hold & 0x03ffff | value << 16,
                    _ => self.hold & 0xff03ff | value << 8,
                };
            } else {
                let value = (bits as u32 & 15) * if self.habits & 1 != 0 { 0x10 } else { 0x11 };
                self.hold = match control >> 4 & 3 {
                    0 if self.habits & 2 != 0 => self.colour[((planes & 15) ^ other) as usize],
                    0 => self.colour[(seen & 15) as usize],
                    1 => self.hold & 0xffff00 | value,
                    2 => self.hold & 0x00ffff | value << 16,
                    _ => self.hold & 0xff00ff | value << 8,
                };
            }
            self.hold
        } else if count == 6 && self.half & KILL_HALF == 0 && self.halved(seen, con0 & DUAL != 0) {
            self.colour[(seen & 31) as usize] >> 1 & 0x7f7f7f
        } else {
            self.colour[seen as usize]
        };
        if sprites == 0 {
            return colour;
        }
        self.sprite_colour(sprites, behind).unwrap_or(colour)
    }

    /// Half-brite: the sixth bit, after BPLCON4.
    fn halved(&self, seen: u8, dual: bool) -> bool {
        if self.habits & 8 != 0 {
            seen >> 5 == 1
        } else {
            seen & 32 != 0 && !dual
        }
    }

    /// The sprite in front of the others, if it is in front of the playfield too.
    fn sprite_colour(&self, sprites: u16, behind: u16) -> Option<u32> {
        let pair = sprites.trailing_zeros() as u16 / 4;
        if pair >= behind {
            return None;
        }
        let pixel = sprites >> (4 * pair) & 15;
        let (even, odd) = (self.con[4] & 0xf0, self.con[4] << 4 & 0xf0);
        let index = if self.sprite[pair as usize * 2 + 1].attached {
            odd + pixel
        } else if pixel & 3 != 0 {
            even + 4 * pair + (pixel & 3)
        } else {
            odd + 4 * pair + (pixel >> 2)
        };
        let colour = self.colour[index as usize];
        if self.habits & 8 != 0
            && index >> 5 == 1
            && Self::count(self.mode) == 6
            && self.half & KILL_HALF == 0
        {
            return Some(self.colour[index as usize & 31] >> 1 & 0x7f7f7f);
        }
        Some(colour)
    }
}
