//! The machine: Agnus, Denise, Paula, the two CIAs, the keyboard and the ports on one clock, the memory map, and the bus the CPU sees.
//!
//! Original code (MIT). The CPU is the caller's: it gives the time of each of its bus accesses, and the machine answers with the data and the
//! colour clocks the CPU had to wait. Memory is the caller's too (`Memory`), so that a copy of `Machine` and of the RAM is a snapshot.

use crate::agnus::{Agnus, Bus, CLOCKS, MOST_CLOCKS, NO_REGISTER};
use crate::cia::Cia;
use crate::denise::{Denise, FINE_PIXELS, PIXELS};
use crate::keyboard::Keyboard;
use crate::lisa::{self, Lisa};
use crate::paula::{Paula, Requests};
use crate::ports::Port;
use crate::sound::{Sound, CLOCK_RATE_NTSC};

/// Hires pixels of a line of a PAL Amiga 500's picture, and its lines; `Machine::picture_width` has the others'.
pub const PICTURE_WIDTH: usize = CLOCKS as usize * PIXELS;
pub const PICTURE_LINES: usize = 313;
/// The colour clock at which a row of the picture starts when it has another width than PICTURE_WIDTH.
const ROW_START: usize = 0x12;
/// Colour clocks of the longest line of an NTSC picture.
const NTSC_CLOCKS: usize = CLOCKS as usize + 1;
/// Super-hires pixels of a line of the Amiga 1200's picture.
pub const WIDE_WIDTH: usize = CLOCKS as usize * lisa::PIXELS;

const FAST_BASE: u32 = 0x20_0000;
const SLOW_BASE: u32 = 0xc0_0000;
/// The event counters' pulses: CIA A's once a frame, CIA B's once a line.
const FRAME_PULSE: (u16, u16) = (5, 0x54);
const LINE_PULSE: u16 = 0x66;
/// Where a line's display window is noted: in the middle of its picture, away from the changes a Copper makes between two lines.
const WINDOW_NOTED: u16 = 0x74;
/// The horizontal counter starts a line at 2, in super high resolution pixels: a window with a start before that never opens.
const FIRST_START: u16 = 8;
/// Where a caller's frame ends: the last line's borders are drawn by then. It is where vAmiga ends one, so that frames compare.
const FRAME_END: (u16, u16) = (0, 0x12);
/// The CPU as an owner of the bus.
const CPU: u8 = 1;
/// Colour clocks of an E clock.
const E_CLOCK: u8 = 5;

/// The caller's memory. The sizes of chip RAM and of the ROM are powers of two, the others' any even number, or 0; `rom` answers at $F80000 to $FFFFFF, and at 0 until CIA A's port turns that off.
pub struct Memory<'a> {
    pub chip: &'a mut [u8],
    pub slow: &'a mut [u8],
    pub fast: &'a mut [u8],
    pub rom: &'a [u8],
    /// `Machine::picture_width` times PICTURE_LINES pixels, or empty: no picture is kept. Twice that takes the frames in turn, so that the last one
    /// stays whole while a CPU that got no slot of the bus is still waiting in the next (`Machine::whole_picture`).
    pub picture: &'a mut [u16],
    /// The Amiga 1200's picture, in the same way: WIDE_WIDTH times PICTURE_LINES pixels, $00RRGGBB.
    pub wide: &'a mut [u32],
    /// Stereo samples, and how many `Machine::samples` has filled; a full buffer takes no more.
    pub samples: &'a mut [[i16; 2]],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    Chip,
    Slow,
    Fast,
    Rom,
    Cia,
    Custom,
    Nowhere,
}

/// The chip that draws: Denise, or Lisa in the Amiga 1200.
#[derive(Clone)]
pub enum Video {
    Denise(Denise),
    Lisa(Lisa),
}

impl Video {
    pub(crate) fn write(&mut self, register: u16, value: u16) {
        match self {
            Video::Denise(denise) => denise.write(register, value),
            Video::Lisa(lisa) => lisa.write(register, value),
        }
    }
}

#[derive(Clone)]
pub struct Machine {
    pub agnus: Agnus,
    pub video: Video,
    pub paula: Paula,
    pub cia: [Cia; 2],
    pub keyboard: Keyboard,
    pub ports: [Port; 2],
    pub sound: Option<Sound>,
    /// Samples written to `Memory::samples` since the caller last set it to 0.
    pub samples: usize,
    /// Colour clocks of a line of the picture.
    clocks_drawn: usize,
    /// The clock after the last one drawn on this row, and its line.
    row_end: usize,
    last_line: usize,
    /// The bus in the present colour clock, and whether Denise has drawn it.
    bus: Bus,
    drawn: bool,
    /// Who had the bus in each clock of the line, as far as it has come: 1 is the CPU.
    pub owners: [u8; MOST_CLOCKS],
    /// Colour clocks until the CIAs' next tick.
    tick: u8,
    /// The CPU's missed slots in a row.
    missed: u8,
    /// The first frame has no pulse for CIA A.
    frames: u32,
    /// A frame has ended since the caller last set it to false.
    pub frame_over: bool,
    /// The display windows of the lines since the caller last cleared this, in one box: left, top, right, bottom, in super high
    /// resolution pixels (four to one that DIWSTRT counts) and in lines; right and bottom are the first ones outside. All 0: none was open.
    pub window: [u16; 4],
    /// The lines of the frame before.
    lines: u16,
    /// The ROM never answers at 0 again, whatever CIA A's port says (as Gayle does it on the A600 and the A1200): for a caller whose ROM
    /// holds nothing a program could want there.
    pub overlay_over: bool,
    /// The last word on the chips' data bus.
    data: u16,
}

/// The pixels of one colour clock into a picture `width` wide, or into one of two in turn, at each row, column and frame of `places`. A programmed
/// beam may leave the picture.
fn keep<T: Copy>(
    picture: &mut [T],
    pixels: &[T],
    width: usize,
    places: [(usize, usize, usize); 2],
) {
    let one = width * PICTURE_LINES;
    for (row, column, frame) in places {
        if row >= PICTURE_LINES || column >= width / pixels.len() {
            continue;
        }
        let mut at = row * width + column * pixels.len();
        if picture.len() >= 2 * one {
            at += (frame & 1) * one;
        }
        if let Some(place) = picture.get_mut(at..at + pixels.len()) {
            place.copy_from_slice(pixels);
        }
    }
}

impl Machine {
    /// A machine just switched on, its beam at line `v`, clock `h`, and `tick` colour clocks before the CIAs' first tick.
    pub fn new(v: u16, h: u16, tick: u8) -> Self {
        Self::with(Agnus::new(), Video::Denise(Denise::new()), v, h, tick)
    }

    /// The same for an Amiga 1200: Alice and Lisa. Its CPU has a bus of 32 bits, `read_long` and `write_long`.
    pub fn amiga_1200(v: u16, h: u16, tick: u8) -> Self {
        let mut machine = Self::with(Agnus::alice(), Video::Lisa(Lisa::new()), v, h, tick);
        machine.paula.prompt = true;
        machine
    }

    fn with(mut agnus: Agnus, video: Video, v: u16, h: u16, tick: u8) -> Self {
        (agnus.v, agnus.h) = (v, h);
        Machine {
            agnus,
            video,
            paula: Paula::new(),
            cia: [Cia::new(false), Cia::new(true)],
            keyboard: Keyboard::new(false),
            ports: Default::default(),
            sound: None,
            samples: 0,
            clocks_drawn: CLOCKS as usize,
            row_end: CLOCKS as usize,
            last_line: 0,
            bus: Bus {
                register: NO_REGISTER,
                ..Default::default()
            },
            drawn: true,
            owners: [0; MOST_CLOCKS],
            tick,
            window: [0; 4],
            missed: 0,
            frames: 0,
            frame_over: false,
            overlay_over: false,
            lines: 313,
            data: 0,
        }
    }

    fn is_1200(&self) -> bool {
        matches!(self.video, Video::Lisa(_))
    }

    /// Which Amiga this is, to be said before its first clock: the ECS Denise in place of the first one; 60 Hz in place of 50. Agnus is
    /// always the ECS one, as in the later Amiga 500. An Amiga 1200 is PAL and takes no other model.
    pub fn model(&mut self, ecs: bool, ntsc: bool) {
        let Video::Denise(denise) = &mut self.video else {
            return;
        };
        denise.ecs = ecs;
        if ntsc {
            self.agnus.beamcon0 = 0;
            if let Some(sound) = &mut self.sound {
                *sound = sound.at_clock_rate(CLOCK_RATE_NTSC);
            }
        }
        self.clocks_drawn = if ecs || ntsc {
            NTSC_CLOCKS
        } else {
            CLOCKS as usize
        };
    }

    /// Pixels a colour clock has in the picture: high resolution, or super high with the ECS Denise or Lisa.
    fn pixels(&self) -> usize {
        match &self.video {
            Video::Denise(denise) if denise.ecs => FINE_PIXELS,
            Video::Denise(_) => PIXELS,
            Video::Lisa(_) => lisa::PIXELS,
        }
    }

    pub fn picture_width(&self) -> usize {
        self.clocks_drawn * self.pixels()
    }

    /// The interrupt level the CPU sees now.
    pub fn interrupt_level(&self) -> u8 {
        self.paula.interrupt_level()
    }

    /// With room for two pictures, the one the last complete frame is in.
    pub fn whole_picture(&self) -> u32 {
        !self.frames & 1
    }

    /// Who has the bus in the present colour clock.
    pub fn owner(&self) -> u8 {
        self.bus.owner
    }

    /// Draws the present colour clock: after it no write can count in it any more.
    fn draw(&mut self, memory: &mut Memory) {
        if self.drawn {
            return;
        }
        self.drawn = true;
        let (v, h) = (self.agnus.v as usize, self.agnus.h as usize);
        let width = self.picture_width();
        let mut at = [(v, h, self.frames as usize); 2];
        if self.clocks_drawn != CLOCKS as usize {
            // With lines of more than one length each starts its own row, where the screen's blanking ends: what comes before is still on the
            // row above, whose last clock is `row_end`.
            let (row, column, frame) = &mut at[0];
            if h < ROW_START {
                (*row, *frame) = if v > 0 {
                    (v - 1, *frame)
                } else {
                    (self.last_line, frame.wrapping_sub(1))
                };
                *column = (self.row_end + h).wrapping_sub(ROW_START);
            } else {
                *column = h - ROW_START;
                (self.row_end, self.last_line) = (h + 1, v);
            }
            at[1] = at[0];
        } else if v == 0 && h < 16 {
            // The first pixels of a frame are the end of the last line of the one before.
            at[1] = (self.lines as usize, h, at[0].2 ^ 1);
        }
        let bus = self.bus;
        match &mut self.video {
            Video::Denise(denise) if denise.ecs => {
                let pixels = denise.clock_fine(h as u16, bus.register, bus.data);
                keep(memory.picture, &pixels, width, at);
            }
            Video::Denise(denise) => {
                let pixels = denise.clock(h as u16, bus.register, bus.data);
                keep(memory.picture, &pixels, width, at);
            }
            Video::Lisa(lisa) => {
                let words = lisa.words(&bus);
                let pixels = lisa.clock(h as u16, bus.register, words);
                keep(memory.wide, &pixels, width, at);
            }
        }
    }

    /// One colour clock of all the chips.
    pub fn clock(&mut self, memory: &mut Memory) {
        self.draw(memory);
        let line = self.agnus.v;
        self.bus = self.agnus.clock(memory.chip);
        self.drawn = false;
        if self.bus.owner != 0 {
            self.data = self.bus.data;
        }
        let (v, h) = (self.agnus.v, self.agnus.h);
        self.owners[h as usize] = self.bus.owner;
        if v == 0 && h == 0 {
            self.frames += 1;
            self.lines = line + 1;
        }
        if (v, h) == FRAME_END {
            self.frame_over = true;
        }
        if self.tick == 0 {
            self.tick = E_CLOCK;
            for cia in &mut self.cia {
                cia.tick();
            }
        }
        self.tick -= 1;
        if (v, h) == FRAME_PULSE && self.frames > 0 {
            self.cia[0].count_event();
        }
        if h == WINDOW_NOTED && self.agnus.window_is_open() {
            self.note_window(v);
        }
        if h == LINE_PULSE {
            self.cia[1].count_event();
        }
        if let Some(bit) = self.keyboard.clock(self.cia[0].holds_serial_line()) {
            self.cia[0].serial_bit(bit);
        }
        let lines =
            (self.cia[0].interrupts() as u16) << 3 | (self.cia[1].interrupts() as u16) << 13;
        let requests = self.paula.clock(
            h,
            self.bus.register,
            self.bus.data,
            self.agnus.interrupts() | lines,
        );
        self.sound_requests(requests);
        if let Some(sound) = &mut self.sound {
            let bright = self.cia[0].pins(0) & 2 == 0;
            if let Some(sample) = sound.clock(self.paula.sound(), bright) {
                if let Some(place) = memory.samples.get_mut(self.samples) {
                    *place = sample;
                    self.samples += 1;
                }
            }
        }
    }

    fn note_window(&mut self, v: u16) {
        let [start, stop] = match &self.video {
            Video::Denise(denise) => denise.window().map(|x| 4 * x),
            Video::Lisa(lisa) => lisa.window(),
        };
        if start < FIRST_START {
            return;
        }
        // One that stops before it starts is open to the end of the line. DIWHIGH can name one, and does by accident when only DIWSTRT follows it.
        let stop = if stop > start { stop } else { u16::MAX };
        let [left, top, right, bottom] = self.window;
        self.window = if bottom == 0 {
            [start, v, stop, v + 1]
        } else {
            [
                left.min(start),
                top.min(v),
                right.max(stop),
                bottom.max(v + 1),
            ]
        };
    }

    fn sound_requests(&mut self, requests: Requests) {
        self.agnus.sound_requests(requests.words, requests.restarts);
    }

    // ---- the memory map

    fn place(&self, memory: &Memory, address: u32) -> Place {
        let within = |base: u32, size: usize| address >= base && ((address - base) as usize) < size;
        match address {
            0..=0x1f_ffff
                if !self.overlay_over
                    && self.cia[0].pins(0) & 1 != 0
                    && address < 0x10_0000
                    && !memory.rom.is_empty() =>
            {
                Place::Rom
            }
            0..=0x1f_ffff => Place::Chip,
            0xa0_0000..=0xbf_ffff => Place::Cia,
            0xf8_0000.. => Place::Rom,
            _ if within(FAST_BASE, memory.fast.len()) => Place::Fast,
            _ if within(SLOW_BASE, memory.slow.len()) => Place::Slow,
            0xdf_0000..=0xdf_ffff => Place::Custom,
            0xc0_0000..=0xd7_ffff if !self.is_1200() => Place::Custom,
            _ => Place::Nowhere,
        }
    }

    /// Waits for a slot of the chips' bus. Returns the colour clocks that took. The slot is an Amiga 1200's CPU's own once: its next access
    /// waits for another, and that counts as a miss.
    fn wait_for_bus(&mut self, memory: &mut Memory) -> u32 {
        let mut waited = 0;
        while self.bus.owner != 0 {
            self.missed = self.missed.saturating_add(1);
            self.agnus.hold_blitter = self.missed >= 3;
            self.clock(memory);
            waited += 1;
        }
        self.owners[self.agnus.h as usize] = CPU;
        if self.is_1200() {
            self.bus.owner = CPU;
        }
        self.missed = 0;
        self.agnus.hold_blitter = false;
        waited
    }

    /// Waits for the part of the E clock in which a CIA answers: the clock after a tick, the second in an Amiga 1200, and three clocks at least.
    pub fn wait_for_cia(&mut self, memory: &mut Memory) -> u32 {
        let mut waited = 0;
        let answers = if self.is_1200() { 2 } else { 3 };
        while waited < 3 || self.tick != answers {
            self.clock(memory);
            waited += 1;
        }
        waited
    }

    /// A read of the CPU: a word at an even address, or a byte. Returns it, and the colour clocks the CPU waited.
    pub fn read(&mut self, memory: &mut Memory, address: u32, byte: bool) -> (u16, u32) {
        let address = address & 0xff_ffff;
        let place = self.place(memory, address);
        let waited = match place {
            Place::Chip | Place::Slow | Place::Custom => self.wait_for_bus(memory),
            Place::Cia => self.wait_for_cia(memory),
            _ => 0,
        };
        // Chip RAM and the ROM repeat over their window; the others end where they end.
        // Only a 68EC020 has words at odd addresses.
        let from = |ram: &[u8], at: u32| {
            let at = (at & !(byte as u32)) as usize % ram.len();
            u16::from_be_bytes([ram[at], ram[(at + 1) % ram.len()]])
        };
        let word = match place {
            Place::Chip => from(memory.chip, address),
            Place::Slow => from(memory.slow, address - SLOW_BASE),
            Place::Fast => from(memory.fast, address - FAST_BASE),
            Place::Rom => from(memory.rom, address),
            Place::Cia => self.cia_read(address, byte),
            Place::Custom => self.custom_read(address as u16 & 0x1fe),
            Place::Nowhere => self.data,
        };
        if matches!(place, Place::Chip | Place::Slow | Place::Custom) {
            self.data = word;
        }
        (
            if !byte {
                word
            } else if address & 1 == 0 {
                word >> 8
            } else {
                word & 0xff
            },
            waited,
        )
    }

    /// A write of the CPU. A byte is on both halves of the bus.
    pub fn write(&mut self, memory: &mut Memory, address: u32, value: u16, byte: bool) -> u32 {
        let address = address & 0xff_ffff;
        let place = self.place(memory, address);
        let waited = match place {
            Place::Chip | Place::Slow | Place::Custom => self.wait_for_bus(memory),
            Place::Cia => self.wait_for_cia(memory),
            _ => 0,
        };
        let value = if byte { (value & 0xff) * 0x101 } else { value };
        let to = |ram: &mut [u8], at: u32| {
            let at = at as usize % ram.len();
            let bytes = value.to_be_bytes();
            if byte {
                ram[at] = bytes[0];
            } else {
                ram[at] = bytes[0];
                let next = (at + 1) % ram.len();
                ram[next] = bytes[1];
            }
        };
        match place {
            Place::Chip => to(memory.chip, address),
            Place::Slow => to(memory.slow, address - SLOW_BASE),
            Place::Fast => to(memory.fast, address - FAST_BASE),
            Place::Cia => self.cia_write(address, value, byte),
            Place::Custom => self.custom_write(address as u16 & 0x1fe, value),
            Place::Rom | Place::Nowhere => {}
        }
        if matches!(place, Place::Chip | Place::Slow | Place::Custom) {
            self.data = value;
        }
        waited
    }

    /// A read of 32 bits in one clock of the bus, at an address divisible by four: an Amiga 1200's chip RAM, ROM and fast RAM.
    pub fn read_long(&mut self, memory: &mut Memory, address: u32) -> (u32, u32) {
        let (high, waited) = self.read(memory, address, false);
        self.same_slot(memory, address);
        let (low, _) = self.read(memory, address + 2, false);
        ((high as u32) << 16 | low as u32, waited)
    }

    /// The same for a write.
    pub fn write_long(&mut self, memory: &mut Memory, address: u32, value: u32) -> u32 {
        let waited = self.write(memory, address, (value >> 16) as u16, false);
        self.same_slot(memory, address);
        self.write(memory, address + 2, value as u16, false);
        waited
    }

    /// The second word of a long has the first one's slot.
    fn same_slot(&mut self, memory: &Memory, address: u32) {
        if self.place(memory, address & 0xff_ffff) == Place::Chip {
            self.bus.owner = 0;
        }
    }

    /// CIA A sits on the low half of the bus and answers when A12 is 0, CIA B on the high half when A13 is 0.
    fn cia_read(&mut self, address: u32, byte: bool) -> u16 {
        let register = (address >> 8 & 15) as u8;
        let (low, high) = (!byte || address & 1 == 1, !byte || address & 1 == 0);
        let mut word = self.data;
        if address & 0x1000 == 0 && low {
            word = word & 0xff00 | self.cia[0].read(register) as u16;
        }
        if address & 0x2000 == 0 && high {
            word = word & 0x00ff | (self.cia[1].read(register) as u16) << 8;
        }
        word
    }

    fn cia_write(&mut self, address: u32, value: u16, byte: bool) {
        let register = (address >> 8 & 15) as u8;
        let _ = byte;
        if address & 0x1000 == 0 {
            self.cia[0].write(register, value as u8);
        }
        if address & 0x2000 == 0 {
            self.cia[1].write(register, (value >> 8) as u8);
        }
    }

    // ---- the custom registers

    /// DMACONR: the channels, and the Blitter's busy and zero flags.
    pub fn dmaconr(&self) -> u16 {
        self.agnus.dmacon
            | (self.agnus.blitter_busy() as u16) << 14
            | (self.agnus.blitter.zero() as u16) << 13
    }

    /// What VPOSR and VHPOSR show. Observed on vAmiga: five clocks ahead of the beam, the line
    /// two clocks later than the clock's return to 0.
    fn beam_ahead(&self) -> (u16, u16) {
        let (v, h) = (self.agnus.v, self.agnus.h + 5);
        let clocks = self.agnus.clocks();
        if h < clocks {
            (v, h)
        } else if h < clocks + 2 {
            (v, h - clocks)
        } else {
            (
                if v + 1 < self.agnus.lines() { v + 1 } else { 0 },
                h - clocks,
            )
        }
    }

    fn custom_read(&mut self, register: u16) -> u16 {
        let (v, h) = self.beam_ahead();
        match register {
            0x002 => self.dmaconr(),
            0x004 => {
                (self.agnus.long as u16) << 15
                    | if self.is_1200() { 0x2300 } else { 0x2000 }
                    | (self.agnus.long_line as u16) << 7
                    | v >> 8
            }
            0x006 => v << 8 | h,
            0x008 => 0,
            0x00a | 0x00c => self.ports[(register >> 1 & 1) as usize ^ 1].read(),
            0x00e => match &mut self.video {
                Video::Denise(denise) => denise.collisions(),
                Video::Lisa(lisa) => lisa.collisions(),
            },
            0x010 | 0x016 | 0x01c | 0x01e => self.paula.read(register),
            0x012 | 0x014 => 0,
            0x018 => self.paula.serial(),
            0x01a => 0,
            // DENISEID, or LISAID: the first Denise has none.
            0x07c => match &self.video {
                Video::Denise(denise) if denise.ecs => 0xfffc,
                Video::Denise(_) => 0xffff,
                Video::Lisa(_) => 0x00f8,
            },
            // A register that only takes writes gives what the last owner of the bus left on it, and takes that as a write: strobes
            // such as COPJMP1 are often read.
            _ => {
                self.custom_write(register, self.data);
                self.data
            }
        }
    }

    fn custom_write(&mut self, register: u16, value: u16) {
        self.agnus.write(register, value);
        self.video.write(register, value);
        let requests = self.paula.write(register, value);
        self.sound_requests(requests);
        if register == 0x036 {
            self.ports.iter_mut().for_each(|port| port.preset(value));
        }
    }
}
