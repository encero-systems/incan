// Quicksort Benchmark
// Sort 1,000,000 random integers in-place

/// Sort the half-open range `low..high` in place around each partition's pivot.
fn quicksort(arr: &mut [i64], low: usize, high: usize) {
    if low + 1 < high {
        let pivot_idx = partition(arr, low, high);
        quicksort(arr, low, pivot_idx);
        quicksort(arr, pivot_idx + 1, high);
    }
}

/// Use the range's last item as the pivot and return its final index.
fn partition(arr: &mut [i64], low: usize, high: usize) -> usize {
    let last = high - 1;
    let pivot = arr[last];
    let mut i = low;

    for j in low..last {
        if arr[j] <= pivot {
            arr.swap(i, j);
            i += 1;
        }
    }

    arr.swap(i, last);
    i
}

fn generate_random_array(size: usize, seed: i64) -> Vec<i64> {
    // Simple LCG random number generator for reproducibility
    let mut arr = Vec::with_capacity(size);
    let mut state = seed;
    for _ in 0..size {
        state = (state.wrapping_mul(1103515245).wrapping_add(12345)) % 2147483648;
        arr.push(state % 1000000);
    }
    arr
}

fn main() {
    let size = 1_000_000;
    let mut arr = generate_random_array(size, 42);
    quicksort(&mut arr, 0, size);
    println!("Sorted {} elements", size);
    println!("First 5: {}, {}, {}, {}, {}", arr[0], arr[1], arr[2], arr[3], arr[4]);
}
