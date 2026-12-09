import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';
import { runDataset } from '../src/batch-adapter.cjs';

test('interface calls receive unchanged inputs, case state, fixtures, and transform', async () => {
	const packageRoot = await mkdtemp(path.join(os.tmpdir(), 'open-contract-js-interface-'));
	const originalDirectory = process.cwd();
	const sourcePath = path.join(packageRoot, 'implementation.mjs');
	await writeFile(path.join(packageRoot, 'package.json'), '{"type":"module"}');
	await writeFile(sourcePath, [
		'export class Calculator {',
		'  constructor(initialValue) { this.value = initialValue; }',
		'  add(amount) { this.value += amount; return this.value; }',
		'  reset() { this.value = 0; }',
		'}',
	].join('\n'));
	process.chdir(packageRoot);
	const fixtureCalls = [];
	const inputA = { initialValue: 2 };
	const inputB = { amount: 3 };
	try {
		const { Calculator } = await import(pathToFileURL(sourcePath).href);
		const report = await runDataset({
			package: '.', coverage_sources: ['implementation.mjs'],
			requests: [
				{ key: { dataset_id: '0', case_id: 'sequence', step_id: 'construct' }, interface_id: 'Calculator.constructor', input: inputA, case_fixture: 'seed' },
				{ key: { dataset_id: '0', case_id: 'sequence', step_id: 'second' }, interface_id: 'Calculator.add', input: inputB, fixture: 'increment' },
			],
		}, async () => ({
			run_fixture(name, context) {
				fixtureCalls.push(name);
				context.state.value = (context.state.value ?? 0) + (name === 'seed' ? 10 : 1);
			},
			transform: value => ({ transformed: value }),
			function_wrapper(interfaceId, input, transform, context) {
				assert.equal(input, context.step_id === 'construct' ? inputA : inputB);
				if (interfaceId === 'Calculator.constructor') {
					context.state.instance = new Calculator(input.initialValue + context.state.value);
					return transform({ value: context.state.instance.value });
				}
				assert.equal(interfaceId, 'Calculator.add');
				return transform({ value: context.state.instance.add(input.amount) });
			},
		}));
		assert.deepEqual(fixtureCalls, ['seed', 'increment']);
		assert.deepEqual(report.results.map(result => result.output), [
			{ transformed: { value: 12 } }, { transformed: { value: 15 } },
		]);
	} finally {
		process.chdir(originalDirectory);
		await rm(packageRoot, { recursive: true, force: true });
	}
});
