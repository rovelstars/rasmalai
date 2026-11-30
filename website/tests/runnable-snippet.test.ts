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
});
