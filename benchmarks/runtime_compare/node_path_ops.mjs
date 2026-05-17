import path from "node:path";

const ITERATIONS = 300_000;

let checksum = 0;
for (let i = 0; i < ITERATIONS; ++i) {
  const normalized = path.normalize("/tmp/project/nested/../leaf0.ts");
  const relative = path.relative("/tmp/project", normalized);
  if (path.isAbsolute(normalized)) {
    checksum += 1;
  }
  if (path.extname(normalized) === ".ts") {
    checksum += 3;
  }
  if (path.basename(normalized) === "leaf0.ts") {
    checksum += 7;
  }
  if (relative === "leaf0.ts") {
    checksum += 11;
  }
}

console.log(checksum);