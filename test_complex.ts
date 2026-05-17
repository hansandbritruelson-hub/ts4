
var x: number = 1;
var y: string = "1";
var z: any = 1;
var a: any = "bob";

var anyArr = [];
anyArr.push(x);
anyArr.push(y);
console.log("any array", anyArr);


var numberArray: number[] = [];
numberArray.push(1); // fast path
numberArray.push(x); // fast path
numberArray.push(z); // compiler knows z is any so it emits a check to see if z is correct type. if not, throws a runtime error. If it is, it extracts the number from the dynamic type and puts the number in the array.

// numberArray.push(y); // compiler error
// numberArray.push("1"); // compiler error
console.log("number array", numberArray);

var stringArray: string[] = [];
stringArray.push("1"); // fast path
stringArray.push(y); // fast path
stringArray.push(a); // compiler emits a type check for a, throwing a runtime error if not correct type.
// stringArray.push(x); // compiler error
// stringArray.push(1); // compiler error
console.log("string array", stringArray);

class Cat {
    age: number = 0;
}

var catArray: Cat[] = [];
catArray.push(new Cat());

console.log("cat array", catArray);

const cat = new Cat();
cat.age = 5;
cat.name = "pickles";
console.log(cat); // it should not print Object object like in chrome, it should print Cat { age: 5, name: "pickles" }