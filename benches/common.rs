#[cfg(feature = "pin-init")]
use pin_init::{init_from_closure, InitResult, PinUninit};
#[cfg(feature = "pin-init")]
use std::{convert::Infallible, ptr};

pub(super) const LARGE_N: usize = 1048576;
pub(super) const MIXED_N: usize = 65536;
pub(super) const INSERT_PATH_N: usize = 131072;

#[derive(Clone, Default)]
pub(super) struct NonTrivialElement {
    name: String,
    data: Vec<u64>,
    checksum: u64,
}

impl NonTrivialElement {
    pub(super) fn new(i: usize) -> Self {
        let data = vec![i as u64, i as u64 + 1, i as u64 + 2, i as u64 + 3];
        let checksum = data.iter().copied().fold(i as u64, u64::wrapping_add);
        Self {
            name: format!("element-{i}"),
            data,
            checksum,
        }
    }

    pub(super) fn reset(&mut self, i: usize) {
        self.name.clear();
        self.name.push_str("element-");
        self.name.push_str(&i.to_string());
        self.data.clear();
        self.data
            .extend([i as u64, i as u64 + 1, i as u64 + 2, i as u64 + 3]);
        self.checksum = self.data.iter().copied().fold(i as u64, u64::wrapping_add);
    }
}

#[derive(Clone)]
#[repr(transparent)]
pub(super) struct HugeElement {
    data: [u64; 1024],
}

impl HugeElement {
    pub(super) fn new(i: usize) -> Self {
        let mut data = [0u64; 1024];
        for (j, value) in data.iter_mut().enumerate() {
            *value = i as u64 + j as u64;
        }
        Self { data }
    }
}

#[cfg(feature = "pin-init")]
pub(super) fn non_trivial_pin_init(i: usize) -> impl pin_init::Init<NonTrivialElement, Infallible> {
    init_from_closure(
        move |mut this: PinUninit<'_, NonTrivialElement>| -> InitResult<'_, NonTrivialElement, Infallible> {
            let ptr = this.get_mut().as_mut_ptr();
            let data = vec![i as u64, i as u64 + 1, i as u64 + 2, i as u64 + 3];
            let checksum = data.iter().copied().fold(i as u64, u64::wrapping_add);
            unsafe {
                ptr::addr_of_mut!((*ptr).name).write(format!("element-{i}"));
                ptr::addr_of_mut!((*ptr).data).write(data);
                ptr::addr_of_mut!((*ptr).checksum).write(checksum);
                Ok(this.init_ok())
            }
        },
    )
}

#[cfg(feature = "pin-init")]
pub(super) fn huge_pin_init(i: usize) -> impl pin_init::Init<HugeElement, Infallible> {
    init_from_closure(
        move |mut this: PinUninit<'_, HugeElement>| -> InitResult<'_, HugeElement, Infallible> {
            let ptr = this.get_mut().as_mut_ptr() as *mut u64;

            unsafe {
                for j in 0..1024 {
                    ptr.add(j).write(i as u64 + j as u64);
                }
                Ok(this.init_ok())
            }
        },
    )
}
