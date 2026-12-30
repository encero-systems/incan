//! Tests of the standard primitives that start a copy of this test program. A contained test run refuses to start a
//! program, and the primitives' own tests run contained, so these run with the Platform's uncontained tests.

#[cfg(all(windows, target_pointer_width = "64"))]
mod image_load;
mod pipes;
mod tree_removal;
