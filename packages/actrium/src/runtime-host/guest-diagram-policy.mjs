const diagramEngines = new Set([
  'echarts', 'vega', 'vega-lite', 'chart', 'chartjs', 'dot', 'graphviz',
  'd2', 'mermaid',
]);

export const guestDiagramEngines = [...diagramEngines, 'plantuml'];

// The native PlantUML entry point can access host files during preprocessing
// and image layout. Only pass through plain declarations and relationships.
const plantumlDeclaration = /^(?:participant|actor|boundary|control|entity|database|collections|queue|class|interface|component|abstract class|enum) (?:[\p{L}\p{N}_]+|"[\p{L}\p{N} _.-]+")(?: as [\p{L}\p{N}_]+)?$/u;
const plantumlRelation = /^[\p{L}\p{N}_]+\s*(?:<?[-.]+>{0,2}|<\|[-.]+|[-.]+\|>|[o*]--|--[o*])\s*[\p{L}\p{N}_]+$/u;
const plantumlLabel = /^[\p{L}\p{M}\p{N} .,!?_()-]+$/u;

function isPlainPlantumlRelation(statement) {
  const colon = statement.indexOf(':');
  if (colon === -1) return plantumlRelation.test(statement);
  return plantumlRelation.test(statement.slice(0, colon).trimEnd())
    && plantumlLabel.test(statement.slice(colon + 1).trimStart());
}

export function canRenderGuestDiagram({ engine, code }) {
  if (engine !== 'plantuml') return diagramEngines.has(engine);
  return code.split(/\r?\n/).every((line) => {
    const statement = line.trim();
    return !statement || statement === '@startuml' || statement === '@enduml'
      || plantumlDeclaration.test(statement) || isPlainPlantumlRelation(statement);
  });
}
