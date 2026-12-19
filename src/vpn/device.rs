//! One packet per read, one packet per write. Back pressure on the TUN
//! descriptor must not grow an unbounded queue during a large download.
use smoltcp::{
    phy::{self, DeviceCapabilities, Medium},
    time::Instant,
};
use std::collections::VecDeque;

pub(super) const MTU: usize = 8192;
const BURST: usize = 32;

#[derive(Default)]
pub(super) struct Device {
    pub input: Option<Vec<u8>>,
    pub output: VecDeque<Vec<u8>>,
}

impl phy::Device for Device {
    type RxToken<'a> = Read;
    type TxToken<'a> = Write<'a>;

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = MTU;
        caps
    }

    fn receive(&mut self, _: Instant) -> Option<(Read, Write<'_>)> {
        if self.output.len() >= BURST {
            return None;
        }
        self.input
            .take()
            .map(|buf| (Read(buf), Write(&mut self.output)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Write<'_>> {
        (self.output.len() < BURST).then_some(Write(&mut self.output))
    }
}

pub(super) struct Read(Vec<u8>);
impl phy::RxToken for Read {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, fill: F) -> R {
        fill(&self.0)
    }
}

pub(super) struct Write<'a>(&'a mut VecDeque<Vec<u8>>);
impl phy::TxToken for Write<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, fill: F) -> R {
        let mut bytes = vec![0; len];
        let result = fill(&mut bytes);
        self.0.push_back(bytes);
        result
    }
}
