#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| panda_fuzz::targets::text_inputs(data));
