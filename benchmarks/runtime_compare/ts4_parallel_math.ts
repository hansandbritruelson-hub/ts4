const WORKERS: number = 4;
const TOTAL_ITERATIONS: number = 6;
const STEP_COUNT: number = 15;

function computeRange(start: number, end: number, seed: number): number {
    let acc: number = seed;
    for (let i = start; i < end; ++i) {
        acc = acc + 3;
        acc = acc + i;
        acc = acc - i;
        acc = acc + seed;
        acc = acc - seed;
    }
    return acc;
}

let threads: VThread[] = [];
for (var workerIndex = 0; workerIndex < WORKERS; ++workerIndex) {
    threads.push(new VThread());
}

let chunkSize: number = STEP_COUNT / WORKERS;
let promises = [];
for (var taskIndex = 0; taskIndex < WORKERS; ++taskIndex) {
    let start: number = taskIndex * chunkSize;
    let end: number = taskIndex == WORKERS - 1 ? STEP_COUNT : start + chunkSize;
    promises.push(threads[taskIndex].run(computeRange, start, end, 17 + (taskIndex * 13)));
}

let results = await Promise.all(promises);
let checksum: number = 0;
for (var resultIndex = 0; resultIndex < results.length; ++resultIndex) {
    checksum = checksum + results[resultIndex];
}
console.log(checksum);