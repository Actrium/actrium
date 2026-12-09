export async function processSupramarkRequest({ operation, source, engine, options }, { parseJson, render }) {
  if (operation === 'parse') return parseJson(source, options ?? undefined);
  if (operation !== 'render') throw new Error('Unsupported SupraMark runtime operation.');

  const result = await render({ engine, code: source, options: options ?? undefined });
  if (!result.success) throw new Error(result.error?.message ?? result.payload);
  if (result.format !== 'svg') throw new Error('The SupraMark engine did not return SVG.');
  return result.payload;
}
