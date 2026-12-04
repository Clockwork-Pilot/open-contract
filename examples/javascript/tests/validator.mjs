import { greet } from '../src/greeting.mjs';

export function function_wrapper(interface_id, input, transform, _context) {
	if (interface_id !== 'greet') throw new TypeError(`unknown interface ID: ${interface_id}`);
	return transform(greet(input));
}
