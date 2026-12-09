async function main() {
  let input = '';
  for await (const chunk of process.stdin) input += chunk;
  const request = JSON.parse(input);
  const adapterEntrypoint = process.env.OPEN_CONTRACT_LANGUAGE_ENTRYPOINT;
  if (!adapterEntrypoint) throw new Error('OPEN_CONTRACT_LANGUAGE_ENTRYPOINT is required');
  const { runDataset } = require(adapterEntrypoint);
  const report = await runDataset(request, () => import('./validator.mjs'));
  process.stdout.write(JSON.stringify(report));
}

main().catch((error) => {
  process.stderr.write(`${error.stack ?? error}\n`);
  process.exitCode = 1;
});
