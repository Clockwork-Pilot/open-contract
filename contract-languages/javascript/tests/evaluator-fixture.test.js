import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const evaluator = new URL('./fixtures/evaluator.mjs', import.meta.url);

test('JavaScript evaluator fixture runs from its adapter test scope', () => {
	const result = spawnSync(process.execPath, [fileURLToPath(evaluator)], {
		input: JSON.stringify({ value: 4 }),
		encoding: 'utf8',
	});
	assert.equal(result.status, 0, result.stderr);
	assert.deepEqual(JSON.parse(result.stdout), { answer: 5 });
});
