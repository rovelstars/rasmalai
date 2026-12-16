import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
	isLiteralIp,
	isReservedIp,
	originAllowed,
	portAllowed
} from '../infra/wisp-worker/src/guard.ts';

describe('wisp worker origin gate', () => {
	it('allows rovelstars.com subdomains and apex over https', () => {
		assert.ok(originAllowed('https://rasmalai.rovelstars.com'));
		assert.ok(originAllowed('https://wisp.rovelstars.com'));
		assert.ok(originAllowed('https://rovelstars.com'));
		assert.ok(originAllowed('https://deep.sub.rovelstars.com'));
	});

	it('allows loopback http origins', () => {
		assert.ok(originAllowed('http://localhost:5173'));
		assert.ok(originAllowed('http://localhost'));
		assert.ok(originAllowed('http://127.0.0.1:5175'));
	});

	it('rejects everything else', () => {
		assert.ok(!originAllowed(null));
		assert.ok(!originAllowed(''));
		assert.ok(!originAllowed('https://evil.example'));
		assert.ok(!originAllowed('https://rovelstars.com.evil.example'));
		assert.ok(!originAllowed('https://notrovelstars.com'));
		assert.ok(!originAllowed('http://rasmalai.rovelstars.com'));
		assert.ok(!originAllowed('https://localhost:5173'));
		assert.ok(!originAllowed('not a url'));
	});
});

describe('wisp worker destination guards', () => {
	it('allows only the listed ports', () => {
		for (const p of [80, 443, 8080, 8443]) assert.ok(portAllowed(p));
		for (const p of [22, 25, 53, 3306, 6379]) assert.ok(!portAllowed(p));
	});

	it('flags reserved literal IPs', () => {
		for (const ip of ['10.0.0.5', '127.0.0.1', '192.168.1.1', '172.16.0.1', '169.254.1.1', '100.64.0.1', '0.0.0.0', '224.0.0.1', '::1', 'fe80::1', 'fd00::1']) {
			assert.ok(isReservedIp(ip), ip);
		}
		for (const ip of ['1.1.1.1', '8.8.8.8', '172.32.0.1', '100.63.0.1']) {
			assert.ok(!isReservedIp(ip), ip);
		}
	});

	it('detects literal IPs', () => {
		assert.ok(isLiteralIp('1.2.3.4'));
		assert.ok(isLiteralIp('::1'));
		assert.ok(!isLiteralIp('dl-cdn.alpinelinux.org'));
	});
});
