import { expect, test } from "vitest";
import { hintFor, strengthOf } from "./password";

test("a password is judged by what has to be tried to find it", () => {
  const judged = (passwords: string[]) => passwords.map(strengthOf);
  const weak = ["", "moon", "Password1234", "aaaaaaaaaaaaaaaa", "12345678901234", "biscuit ladder"];
  expect(judged(weak)).toEqual(weak.map(() => "weak"));
  expect(judged(["tK4-mvQ9z", "biscuit ladder moon"])).toEqual(["fair", "fair"]);
  expect(judged(["four lamps under the bridge", "xV7$kq2!Lw9@pZ"])).toEqual(["strong", "strong"]);
});

test("a password that others may not accept is pointed out where that matters", () => {
  expect(hintFor("", true)).toBeUndefined();
  expect(hintFor("four lamps under the bridge!", true)).toBe("create.strength_strong");
  expect(hintFor("비밀", true)).toBe("errors.password_not_ascii");
  expect(hintFor("비밀")).toBe("create.strength_weak");
});
