import { Worker, isMainThread, parentPort, workerData } from "node:worker_threads";

const WORKERS = 4;
const STEP_COUNT = 15_000_000;

function computeRange(start, end, seed) {
  let acc = seed;
  for (let i = start; i < end; ++i) {
    acc = acc + 3;
    acc = acc + i;
    acc = acc - i;
    acc = acc + seed;
    acc = acc - seed;
  }
  return acc;
}

if (!isMainThread) {
  parentPort.postMessage(computeRange(workerData.start, workerData.end, workerData.seed));
} else {
  const chunkSize = Math.floor(STEP_COUNT / WORKERS);
  const promises = [];
  for (let i = 0; i < WORKERS; ++i) {
    const start = i * chunkSize;
    const end = i === WORKERS - 1 ? STEP_COUNT : start + chunkSize;
    promises.push(
      new Promise((resolve, reject) => {
        const worker = new Worker(new URL(import.meta.url), {
          workerData: { start, end, seed: 17 + (i * 13) },
        });
        worker.once("message", resolve);
        worker.once("error", reject);
        worker.once("exit", (code) => {
          if (code !== 0) {
            reject(new Error(`worker exited with code ${code}`));
          }
        });
      })
    );
  }
  const results = await Promise.all(promises);
  let checksum = 0;
  for (const value of results) {
    checksum = checksum + value;
  }
  console.log(checksum);
}