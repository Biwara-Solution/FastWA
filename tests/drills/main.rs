#![forbid(unsafe_code)]

mod crash;
mod harness;
mod image;
mod restart;
mod soak;

#[cfg(feature = "dhat-heap")]
#[global_allocator]
static ALLOCATOR: dhat::Alloc = dhat::Alloc;
