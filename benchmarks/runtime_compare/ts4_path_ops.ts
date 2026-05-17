import * as path from "node:path";

const ITERATIONS: number = 300_000;

let checksum: number = 0;
for (var index = 0; index < ITERATIONS; ++index) {
    let normalized = path.normalize("/tmp/project/nested/../leaf0.ts");
    let relative = path.relative("/tmp/project", normalized);
    if (path.isAbsolute(normalized)) {
        checksum = checksum + 1;
    }
    if (path.extname(normalized) == ".ts") {
        checksum = checksum + 3;
    }
    if (path.basename(normalized) == "leaf0.ts") {
        checksum = checksum + 7;
    }
    if (relative == "leaf0.ts") {
        checksum = checksum + 11;
    }
}
console.log(checksum);