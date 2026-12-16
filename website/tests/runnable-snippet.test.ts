import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { runnableSnippet } from '../src/lib/playground/share.ts';

describe('runnableSnippet', () => {
	it('leaves snippets that already declare Main untouched', () => {
		const code = 'fn Main(): Int { return 42; }';
		assert.equal(runnableSnippet(code), code);
	});

	it('wraps top-level statements in Main', () => {
		const out = runnableSnippet('println!("hello")');
		assert.ok(out.includes('fn Main(): Int {'));
		assert.ok(out.includes('println!("hello")'));
		assert.ok(out.includes('return 0;'));
	});

	it('keeps imports and declarations outside Main', () => {
		const out = runnableSnippet('import { Text } from "@std/ui"\nfn Report(): Text { return Text("x") }\nlet shown = Report()');
		assert.ok(out.startsWith('import { Text } from "@std/ui"\nfn Report(): Text { return Text("x") }\n\nfn Main(): Int {'));
		assert.ok(out.includes('fn Main(): Int {\nlet shown = Report()'));
	});

	it('keeps multi-line declarations intact', () => {
		const out = runnableSnippet('class Box {\n    value: Int\n}\nlet b = Box()');
		assert.ok(out.includes('class Box {\n    value: Int\n}\n'));
		assert.ok(out.includes('fn Main(): Int {\nlet b = Box()'));
	});

	it('does not produce an empty Main for declaration-only snippets', () => {
		const out = runnableSnippet('fn helper(): Int { return 1; }');
		assert.ok(out.includes('fn Main(): Int { return 0; }'));
	});

	it('keeps records, interfaces, extensions, tests, and modified functions outside Main', () => {
		const record = runnableSnippet('record Point(x: Int)\nlet p = Point(1)');
		assert.ok(record.startsWith('record Point(x: Int)\n\nfn Main(): Int {'));
		const iface = runnableSnippet('interface Named { fn name(): String; }\nlet x = 1');
		assert.ok(iface.startsWith('interface Named { fn name(): String; }\n\nfn Main(): Int {'));
		const extension = runnableSnippet(
			'extension String {\n    fn twice(): String { return this + this; }\n}\nprintln!("hi".twice())'
		);
		assert.ok(extension.includes('extension String {\n    fn twice(): String { return this + this; }\n}\n\nfn Main(): Int {'));
		const testFn = runnableSnippet('test fn addsUp() { assert(1 + 1 == 2, "math"); }\nprintln!(2)');
		assert.ok(testFn.startsWith('test fn addsUp() { assert(1 + 1 == 2, "math"); }\n\nfn Main(): Int {'));
		const asyncFn = runnableSnippet('async fn compute(): Int { return 42; }\nlet n = await compute()');
		assert.ok(asyncFn.startsWith('async fn compute(): Int { return 42; }\n\nasync fn Main(): Int {'));
		const unsafeFn = runnableSnippet('unsafe fn raw(x: Int): Int { return x; }\nprintln!(raw(1))');
		assert.ok(unsafeFn.startsWith('unsafe fn raw(x: Int): Int { return x; }\n\nfn Main(): Int {'));
		const attributed = runnableSnippet('#[Monomorph(Int)]\nfn scale<T>(x: T): T { return x; }\nprintln!(scale(2))');
		assert.ok(attributed.startsWith('#[Monomorph(Int)]\nfn scale<T>(x: T): T { return x; }\n\nfn Main(): Int {'));
		const docComment = runnableSnippet('/** Doc. */\nfn helper(): Int { return 1; }\nprintln!(helper())');
		assert.ok(docComment.startsWith('/** Doc. */\nfn helper(): Int { return 1; }\n\nfn Main(): Int {'));
		const unsafeBlock = runnableSnippet('unsafe { println!("x"); }');
		assert.ok(unsafeBlock.startsWith('fn Main(): Int {\nunsafe { println!("x"); }'));
	});

	it('keeps block comments with the declaration they document', () => {
		const out = runnableSnippet('/**\n * Scale.\n * @example\n * quote(2.0)\n */\nfn quote(base: Float): Float { return base; }\nprintln!(quote(2.0))');
		assert.ok(out.startsWith('/**\n * Scale.\n * @example\n * quote(2.0)\n */\nfn quote(base: Float): Float { return base; }\n\nfn Main(): Int {'));
	});

	it('wraps top-level await in an async Main', () => {
		const out = runnableSnippet('let data = await Promise.resolve(42);\nprintln!(data)');
		assert.ok(out.startsWith('async fn Main(): Int {\nlet data = await Promise.resolve(42);'));
	});
});
