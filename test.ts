import * as fs from "node:fs";
import * as http from "node:http";
import * as os from "node:os";
import { readFile } from "node:fs/promises";


console.log(os.platform())
console.log(os.arch())
console.log(os.tmpdir())
console.log(http.METHODS[0])
http.validateHeaderName("x-test")
http.validateHeaderValue("x-test", "ok")
console.log(fs.existsSync("Cargo.toml"))

var num: number = 42;
console.log("Num is", num);
var anyVar: any = "This can be any type";
anyVar = 123;
console.log("Any var is", anyVar);

var num2: number = 10;
if (num == num2) {
    console.log("Num and num2 are equal");
} else {
    console.log("Num and num2 are not equal");
}

console.log("Hello world")

var x: number = 5;
function add(a: number, b: number): number {
    let result = x + a + b;
    console.log(result);
    return result;
}

console.log(add(2, 3))

class Animal {
    static count: number = 0;
    name: string;
    age: number;
}

const fido = new Animal();
fido.name = "Fido";
fido.age = 3;
Animal.count++;
console.log(fido.name);
console.log(Animal.count);

var vThreads: VThread[] = [];

for (var i = 0; i < 2; ++i) {
    vThreads.push(new VThread());
}

let promises = []
for (var i = 0; i < vThreads.length; ++i) {
    promises.push(vThreads[i].run(add, 1, 2));
}
let results = await Promise.all(promises);

for (var i = 0; i < results.length; ++i) {
    console.log(results[i]);
}

async function readFileTest(fileName: string): Promise<string> {
    console.log("before");
    let content = await readFile(fileName, "utf-8");
    console.log("after");
    return content;
}

promises = []
for (var i = 0; i < vThreads.length; ++i) {
    promises.push(vThreads[i].run(readFileTest, "test.ts"));
    promises.push(vThreads[i].run(add, 10, 20));
}

results = await Promise.all(promises);
for (var i = 0; i < results.length; ++i) {
    console.log("done");
}

eval("console.log('eval code:', add(fido.age, 2));");
const fn = new Function("a", "b", "console.log('doing new function'); return fido.age + add(a, b);");

console.log(fn(3, 4));

// test node_modules imports
require('dotenv').config()
// or import 'dotenv/config' // for esm

console.log(process.env.TEST === 'test_message');