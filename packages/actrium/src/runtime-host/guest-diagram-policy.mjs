// Guest input must never fall back to the package's trusted renderer.
export function createGuestPlantumlAdapter(renderRestricted) {
  return {
    engine: 'plantuml',
    async render(source) {
      if (typeof renderRestricted !== 'function') {
        throw new Error('Restricted PlantUML rendering unavailable.');
      }
      return renderRestricted(source);
    },
  };
}
