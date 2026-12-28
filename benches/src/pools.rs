//! Guard release batches. Time only consumption of already ordered guards.
use super::application::{Dropped, Item, Owned};
use super::study::{shuffle, Window};
use super::{BlockCapacityLimits, Global, Payload, Storage, SEED};
use hive::{Pool, Pooled, SyncPool, SyncPooled};
use std::hint::black_box;
use std::mem::size_of;
use std::sync::{mpsc, Barrier};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
enum Order {
    Forward,
    Reverse,
    Alternate,
    Random,
}

pub struct Release {
    pub name: String,
    pub items: usize,
    pub slots: u16,
    // Zero means an isolated release on the calling thread.
    pub workers: usize,
    sync: bool,
    payload: Payload,
    order: Order,
}

pub fn cases(contended: bool) -> Vec<Release> {
    let mut cases = Vec::new();
    let mut add = |groups: usize, slots: u16, order: Order, workers: usize| {
        let items = groups * slots as usize;
        for payload in [Payload::Plain, Payload::Cheap, Payload::Owned] {
            for sync in [false, true] {
                if workers > 0 && !sync {
                    continue;
                }
                let pool = if sync { "sync" } else { "pool" };
                let mut name =
                    format!("{pool}_{payload:?}_{order:?}_g{groups}_k{slots}").to_lowercase();
                if workers > 0 {
                    name.push_str(&format!("_w{workers}"));
                }
                cases.push(Release {
                    name,
                    items,
                    slots,
                    workers,
                    sync,
                    payload,
                    order,
                });
            }
        }
    };
    if contended {
        for workers in [1, 2, 4] {
            for order in [Order::Forward, Order::Random] {
                add(100, 1000, order, workers);
            }
        }
    } else {
        for groups in [64, 128, 256, 512] {
            for slots in [4, (4096 / groups) as u16] {
                for order in [
                    Order::Forward,
                    Order::Reverse,
                    Order::Alternate,
                    Order::Random,
                ] {
                    add(groups, slots, order, 0);
                }
            }
        }
        add(100, 1000, Order::Random, 0);
    }
    cases
}

impl Release {
    pub fn guard_bytes(&self) -> usize {
        fn bytes<T>(sync: bool) -> usize {
            if sync {
                size_of::<SyncPooled<T>>()
            } else {
                size_of::<Pooled<'_, T>>()
            }
        }
        match self.payload {
            Payload::Plain => bytes::<u64>(self.sync),
            Payload::Cheap => bytes::<Dropped>(self.sync),
            Payload::Owned => bytes::<Owned<Global>>(self.sync),
        }
    }

    fn limits(&self) -> BlockCapacityLimits {
        BlockCapacityLimits::new(self.slots, self.slots)
    }

    fn prepare<T>(&self, insert: impl FnMut(usize) -> T) -> Vec<T> {
        let mut guards: Vec<_> = (0..self.items).map(insert).collect();
        match self.order {
            Order::Forward => (),
            Order::Reverse => guards.reverse(),
            Order::Random => shuffle(&mut guards, &mut { SEED }),
            Order::Alternate => {
                // Empty odd groups in ascending order, then the remaining even groups.
                let k = self.slots as usize;
                let (mut odd, even): (Vec<_>, Vec<_>) = guards
                    .into_iter()
                    .enumerate()
                    .partition(|(i, _)| i / k % 2 == 1);
                odd.extend(even);
                guards = odd.into_iter().map(|(_, guard)| guard).collect();
            }
        }
        guards
    }

    pub fn run(&self, window: &mut impl Window) {
        self.run_in(Global, window);
    }

    pub fn run_in<A: Storage>(&self, alloc: A, window: &mut impl Window) -> (usize, usize) {
        assert_eq!(self.workers, 0);
        match self.payload {
            Payload::Plain => self.single::<u64, _>(alloc, window),
            Payload::Cheap => self.single::<Dropped, _>(alloc, window),
            Payload::Owned => self.single::<Owned<A>, _>(alloc, window),
        }
    }

    fn single<T: Item, A: Storage>(&self, alloc: A, window: &mut impl Window) -> (usize, usize) {
        fn release<G>(guards: Vec<G>, window: &mut impl Window) {
            let mut input = guards.into_iter();
            window.measure(|| black_box(&mut input).for_each(drop));
            assert_eq!(input.len(), 0);
        }
        let result = if self.sync {
            let pool = SyncPool::try_new_in(alloc, self.limits()).unwrap();
            let guards = self.prepare(|i| pool.insert(T::new(i as u64)));
            assert_eq!(pool.len(), self.items);
            release(guards, window);
            (pool.len(), pool.capacity())
        } else {
            let pool = Pool::try_new_in(alloc, self.limits()).unwrap();
            let guards = self.prepare(|i| pool.insert(T::new(i as u64)));
            assert_eq!(pool.len(), self.items);
            release(guards, window);
            (pool.len(), pool.capacity())
        };
        assert_eq!(result, (0, self.items));
        result
    }

    pub fn contention(&self) -> Duration {
        assert!(self.sync && self.workers > 0);
        match self.payload {
            Payload::Plain => self.parallel::<u64>(),
            Payload::Cheap => self.parallel::<Dropped>(),
            Payload::Owned => self.parallel::<Owned<Global>>(),
        }
    }

    fn parallel<T: Item + Send>(&self) -> Duration {
        let pool = SyncPool::try_new(self.limits()).unwrap();
        let guards = self.prepare(|i| pool.insert(T::new(i as u64)));
        assert_eq!(pool.len(), self.items);
        assert_eq!(self.items % self.workers, 0);
        let mut guards = guards.into_iter();
        let mut inputs: Vec<_> = (0..self.workers)
            .map(|_| {
                guards
                    .by_ref()
                    .take(self.items / self.workers)
                    .collect::<Vec<_>>()
                    .into_iter()
            })
            .collect();
        assert_eq!(guards.len(), 0);
        // Retain each vector in the parent through all joins.
        let elapsed = release_workers(inputs.iter_mut());
        assert!(inputs.iter().all(|i| i.len() == 0));
        assert_eq!((pool.len(), pool.capacity()), (0, self.items));
        elapsed
    }
}

fn release_workers<I: Iterator + Send>(inputs: impl ExactSizeIterator<Item = I>) -> Duration {
    let ready = Barrier::new(inputs.len());
    let spans = std::thread::scope(|scope| {
        // Only publish the barrier after every spawn succeeds. If spawning
        // unwinds, the senders drop before the scope joins existing workers.
        let (starts, jobs): (Vec<_>, Vec<_>) = inputs
            .map(|input| {
                let (start, gate) = mpsc::channel::<&Barrier>();
                let job = scope.spawn(move || {
                    let ready = gate.recv().ok()?;
                    ready.wait();
                    let start = Instant::now();
                    black_box(input).for_each(drop);
                    Some((start, Instant::now()))
                });
                (start, job)
            })
            .unzip();
        for start in starts {
            start.send(&ready).unwrap();
        }
        jobs.into_iter()
            .map(|job| job.join().unwrap().expect("worker received the barrier"))
            .collect::<Vec<_>>()
    });
    // Include scheduling skew after the barrier and all mutex waits.
    let start = spans.iter().map(|s| s.0).min().unwrap();
    let finish = spans.iter().map(|s| s.1).max().unwrap();
    finish.duration_since(start)
}

#[test]
fn partial_launch_cancels_waiting_workers() {
    // Simulate unwinding between spawns without exhausting OS thread limits.
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let mut inputs = [0..1, 0..1];
        let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            release_workers(inputs.iter_mut().enumerate().map(|(i, input)| {
                assert_eq!(i, 0, "second worker unavailable");
                input
            }));
        }));
        done.send((failure.is_err(), inputs)).unwrap();
    });
    let (failed, inputs) = result.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(failed);
    assert_eq!(inputs, [0..1, 0..1]);
}
