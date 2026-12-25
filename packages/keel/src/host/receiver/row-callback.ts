// Host-only signal for #1014. Guest callbacks may legitimately return void or false.
export const skippedRowCallback = Symbol('skippedRowCallback');
