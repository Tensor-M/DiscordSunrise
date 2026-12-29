use iced_x86::Register;

pub(crate) const IS_FRAGMENT: u8 = 4;
const SAVED_REGISTERS: [Register; 16] = [
    Register::RAX,
    Register::RCX,
    Register::RDX,
    Register::RBX,
    Register::RSP,
    Register::RBP,
    Register::RSI,
    Register::RDI,
    Register::R8,
    Register::R9,
    Register::R10,
    Register::R11,
    Register::R12,
    Register::R13,
    Register::R14,
    Register::R15,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Push(u8),
    Grow(u32),
    SetFrame,
    Save(u8, u32),
    Other,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct UnwindInfo<'a> {
    pub flags: u8,
    pub prologue_len: u8,
    pub frame_reg: u8,
    pub frame_off: u32,
    codes: &'a [u8],
}

impl<'a> UnwindInfo<'a> {
    pub fn len_in_bytes(header: [u8; 4]) -> usize {
        4 + (header[2] as usize).next_multiple_of(2) * 2
    }

    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        let header = bytes.get(..4)?;
        if header[0] & 7 != 1 {
            return None;
        }
        Some(Self {
            flags: header[0] >> 3,
            prologue_len: header[1],
            frame_reg: header[3] & 0xF,
            frame_off: u32::from(header[3] >> 4) * 16,
            codes: bytes.get(4..4 + header[2] as usize * 2)?,
        })
    }

    pub fn steps(&self) -> impl Iterator<Item = Option<(u8, Step)>> + 'a {
        let mut rest = self.codes;
        std::iter::from_fn(move || {
            let (&[at, code], _) = rest.split_first_chunk::<2>()?;
            let info = code >> 4;
            let short = || Some(u32::from(u16::from_le_bytes(*rest.get(2..4)?.first_chunk()?)));
            let long = || Some(u32::from_le_bytes(*rest.get(2..6)?.first_chunk()?));
            let step = match code & 0xF {
                0 => Some((1, Step::Push(info))),
                1 if info == 0 => short().map(|size| (2, Step::Grow(size * 8))),
                1 => long().map(|size| (3, Step::Grow(size))),
                2 => Some((1, Step::Grow(u32::from(info) * 8 + 8))),
                3 => Some((1, Step::SetFrame)),
                4 => short().map(|off| (2, Step::Save(info, off * 8))),
                5 => long().map(|off| (3, Step::Save(info, off))),
                8 => Some((2, Step::Other)),
                9 => Some((3, Step::Other)),
                _ => None,
            };
            rest = step.and_then(|(slots, _)| rest.get(slots * 2..)).unwrap_or_default();
            Some(step.map(|(_, step)| (at, step)))
        })
    }

    pub fn frame(&self) -> Option<Frame> {
        let mut size = 0;
        let mut size_after_base = None;
        for step in self.steps() {
            match step?.1 {
                Step::Push(_) => size += 8,
                Step::Grow(by) => size += i32::try_from(by).ok()?,
                Step::SetFrame => size_after_base = Some(size),
                Step::Save(..) | Step::Other => {}
            }
        }
        let base = size_after_base.map(|after| {
            let reg = SAVED_REGISTERS[self.frame_reg as usize];
            (reg, after - size + self.frame_off as i32)
        });
        Some(Frame { size, base })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Frame {
    pub size: i32,
    pub base: Option<(Register, i32)>,
}
