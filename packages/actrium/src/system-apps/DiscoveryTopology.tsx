import React, { useRef, useState } from 'react';
import { Platform, Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import type { AssuranceStatus, Health } from './discovery-assurance';
import {
  cardHeight, cardWidth, topologyLayout,
  type DiscoveredPackage, type DiscoveryConnection, type Inspection, type Point, type Summary,
} from './discovery-graph';

// A missing conclusion and a negative one share the warning color, never
// the underlying Verifier result or the explanation in the inspector.
const warning = { color: '#ff837a', fill: '#3c242a' };
export const appearance = {
  VERIFIED_GREEN: { color: '#17ad70', fill: '#103d30', label: 'Verified controlled' },
  PRECHECK_GREEN: { color: '#adf2b9', fill: '#253e32', label: 'Package precheck passed (Host unverified)' },
  PRECHECK_YELLOW: { color: '#ffd36c', fill: '#403523', label: 'Native workload' },
  PRECHECK_RED: { ...warning, label: 'Permission precheck failed' },
  UNVERIFIED: { ...warning, label: 'Unverified' },
};

export function Indicator({ health, id }: { health?: Health; id: string }) {
  const tone = appearance[health?.status ?? 'UNVERIFIED'] ?? appearance.UNVERIFIED;
  return <View testID={id} accessibilityLabel={tone.label}
    style={{ width: 12, height: 12, borderRadius: 6, backgroundColor: tone.color }} />;
}

const legend: [AssuranceStatus, string][] = [
  ['VERIFIED_GREEN', 'Verified'], ['PRECHECK_GREEN', 'Prechecked'],
  ['PRECHECK_YELLOW', 'Native'], ['PRECHECK_RED', 'Risk or unverified'],
];

type Props = {
  packages: DiscoveredPackage[];
  connection?: DiscoveryConnection;
  summary: Summary;
  inspect(value: Inspection): void;
};

const wire = '#95a8c7';
function Edge({ link, points, zoom, inspect }: ReturnType<typeof topologyLayout>['paths'][number] &
  { zoom: number; inspect: Props['inspect'] }) {
  const end = points[points.length - 1];
  const label = link.connected ? 'Authenticated connection' : link.source + ' → ' + link.target;
  return <>
    {points.slice(1).map((to, index) => {
      const from = points[index];
      const vertical = from.x === to.x;
      const length = Math.abs(vertical ? from.y - to.y : from.x - to.x) * zoom;
      if (!length) return null;
      const count = link.connected ? 1 : Math.max(1, Math.round(length / 10));
      return (
        <Pressable key={index} accessible={index === points.length - 2} accessibilityRole="button"
          accessibilityLabel={label} onPress={() => inspect(link)}
          testID={index === points.length - 2 ? 'edge-' + link.source + '-' + link.target : undefined}
          style={{ position: 'absolute', flexDirection: vertical ? 'column' : 'row', alignItems: 'center',
            left: Math.min(from.x, to.x) * zoom - (vertical ? 10 : 0),
            top: Math.min(from.y, to.y) * zoom - (vertical ? 0 : 10),
            width: vertical ? 20 : length, height: vertical ? length : 20 }}>
          {Array.from({ length: count }, (_, i) => (
            <View key={i} style={{ backgroundColor: wire,
              width: vertical ? 2 : length / count, height: vertical ? length / count : 2,
              opacity: i % 2 ? 0 : 1 }} />
          ))}
        </Pressable>
      );
    })}
    <View pointerEvents="none" style={[styles.arrow, { left: end.x * zoom - 5, top: end.y * zoom - 7 }]} />
  </>;
}

export function DiscoveryTopology({ packages, connection, summary, inspect }: Props) {
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [manual, setManual] = useState<number>();
  const graph = topologyLayout(packages, connection);
  const vertical = useRef<ScrollView>(null);
  const horizontal = useRef<ScrollView>(null);
  const offset = useRef({ x: 0, y: 0 });
  const drag = useRef({ x: 0, y: 0 });
  const desktop = Platform.OS === 'macos' || Platform.OS === 'windows';
  const fit = size.width && size.height
    ? Math.max(0.65, Math.min(1, (size.width - 12) / graph.width, (size.height - 12) / graph.height))
    : 1;
  const zoom = manual ?? fit;
  return (
    <View style={styles.canvas}>
      <View testID="discovery-topology" style={styles.canvas}
        onLayout={event => { const { width, height } = event.nativeEvent.layout; setSize({ width, height }); }}
        onStartShouldSetResponderCapture={({ nativeEvent }) => {
          drag.current = { x: nativeEvent.pageX + offset.current.x, y: nativeEvent.pageY + offset.current.y };
          return false;
        }}
        onMoveShouldSetResponderCapture={({ nativeEvent }) => desktop && (
          Math.abs(drag.current.x - offset.current.x - nativeEvent.pageX) > 5 ||
          Math.abs(drag.current.y - offset.current.y - nativeEvent.pageY) > 5)}
        onResponderMove={({ nativeEvent }) => {
          horizontal.current?.scrollTo({ x: drag.current.x - nativeEvent.pageX, animated: false });
          vertical.current?.scrollTo({ y: drag.current.y - nativeEvent.pageY, animated: false });
        }}>
        <ScrollView ref={vertical} style={styles.canvas} nestedScrollEnabled contentContainerStyle={styles.vertical}
          scrollEventThrottle={16} onScroll={e => { offset.current.y = e.nativeEvent.contentOffset.y; }}>
          <ScrollView ref={horizontal} horizontal nestedScrollEnabled contentContainerStyle={styles.center}
            style={{ height: graph.height * zoom, flexGrow: 0, flexShrink: 0 }}
            scrollEventThrottle={16} onScroll={e => { offset.current.x = e.nativeEvent.contentOffset.x; }}>
            <View style={{ width: graph.width * zoom, height: graph.height * zoom }}>
              {graph.paths.map(path => <Edge key={JSON.stringify(path.link)} {...path} zoom={zoom} inspect={inspect} />)}
              {graph.groups.map(({ item, x, y, width }) => {
                const many = item.instances.length > 1;
                const nodes = item.instances.length ? item.instances : [undefined];
                const name = item.actrType.split('/').pop()?.split('@')[0] || item.reference;
                return (
                  <View key={item.reference} style={[styles.group, many && styles.cluster, {
                    left: x * zoom, top: y * zoom, width: width * zoom, height: cardHeight * zoom,
                  }]}>
                    {nodes.map((instance, index) => {
                      const id = instance?.id;
                      const health = id ? summary.instanceHealth.get(id) : undefined;
                      const tone = appearance[health?.status ?? 'UNVERIFIED'] ?? appearance.UNVERIFIED;
                      const title = many ? name + ' · ' + (index + 1) : name;
                      const key = id ?? 'missing-' + item.reference;
                      return (
                        <Pressable key={key} testID={'node-' + key} accessibilityRole="button"
                          accessibilityLabel={[title, item.role, id, tone.label].filter(Boolean).join(', ')}
                          onPress={() => inspect({ kind: 'Node', reference: item.reference, id })}
                          style={[styles.card, { width: cardWidth * zoom, height: cardHeight * zoom,
                            borderStyle: id ? 'solid' : 'dashed', borderColor: tone.color, backgroundColor: tone.fill }]}>
                          <Indicator id={'status-' + key} health={health} />
                          <Text numberOfLines={2} style={[styles.name, { fontSize: Math.max(11, 15 * zoom) }]}>{title}</Text>
                        </Pressable>
                      );
                    })}
                  </View>
                );
              })}
            </View>
          </ScrollView>
        </ScrollView>
      </View>
      <View style={styles.tools}>
        <View style={styles.legend}>
          {legend.map(([status, label]) => (
            <View key={status} style={styles.row}>
              <Indicator health={{ status }} id={'key-' + status} />
              <Text style={styles.caption}>{label}</Text>
            </View>
          ))}
        </View>
        <View style={styles.row}>
          <Pressable accessibilityRole="button" accessibilityLabel="Zoom out"
            onPress={() => setManual(Math.max(0.6, zoom - 0.2))}><Text style={styles.control}>−</Text></Pressable>
          <Pressable accessibilityRole="button" accessibilityLabel="Fit topology"
            onPress={() => setManual(undefined)}><Text style={styles.control}>Fit</Text></Pressable>
          <Pressable accessibilityRole="button" accessibilityLabel="Zoom in"
            onPress={() => setManual(Math.min(1.8, zoom + 0.2))}><Text style={styles.control}>+</Text></Pressable>
        </View>
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  canvas: { flex: 1, minWidth: 0, minHeight: 0 },
  vertical: { flexGrow: 1, justifyContent: 'center' },
  center: { flexGrow: 1, justifyContent: 'center', alignItems: 'center' },
  group: { position: 'absolute', flexDirection: 'row', justifyContent: 'space-around' },
  cluster: { backgroundColor: '#2a3344', borderRadius: 10 },
  card: { borderRadius: 10, borderWidth: 1.5, paddingHorizontal: 10, gap: 9, flexDirection: 'row', alignItems: 'center' },
  name: { flex: 1, color: '#f3f6fa', fontWeight: '600' },
  arrow: { position: 'absolute', borderLeftWidth: 5, borderRightWidth: 5, borderTopWidth: 7,
    borderLeftColor: 'transparent', borderRightColor: 'transparent', borderTopColor: wire },
  tools: { flexDirection: 'row', flexWrap: 'wrap', justifyContent: 'space-between', alignItems: 'center', gap: 12, padding: 16 },
  legend: { flexDirection: 'row', flexWrap: 'wrap', gap: 14 },
  row: { flexDirection: 'row', alignItems: 'center', gap: 6 },
  caption: { color: '#c5cfdf', fontSize: 12 },
  control: { paddingHorizontal: 12, paddingVertical: 8, backgroundColor: '#293142', borderRadius: 6, fontSize: 14, color: '#ecf2fb' },
});
