mod alloc;
mod cli;

#[global_allocator]
static GLOBAL_ALLOC: alloc::CountingAlloc = alloc::CountingAlloc;

fn main() {
    cli::run();
}
