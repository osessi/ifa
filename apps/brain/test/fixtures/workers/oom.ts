// An extractor that inflates without bound (a zip bomb): it allocates until the heap limit stops it.
const kept: number[][] = [];
for (;;) kept.push(new Array(1_000_000).fill(1));
