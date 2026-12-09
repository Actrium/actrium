import React from 'react';
import { ScrollView, Text, View } from 'react-native';
import { SelectableBlock, SelectableInlineObject, SelectionViewport } from '@goaskaway/supramark-rn-selection';
import MarkdownIt from 'markdown-it';
import fence from 'markdown-it/lib/rules_block/fence.mjs';
import { renderWeatherCard } from '../../packages/actrium/src/runtime-host/guest-weather-card';
import { GuestDiagram, GuestInlineMath } from './GuestDiagram';
import { GuestSelectionDocument } from './GuestSelection';
import { registerGuestMarkdownExtensions } from './guest-markdown-extensions.mjs';
import { inlineText, prepareGuestMarkdown } from './guest-markdown-selection.mjs';

const parser = new MarkdownIt({ html: false, linkify: false });
registerGuestMarkdownExtensions(parser, fence);

function inline(nodes, colors, fontSize) {
  return nodes.map(({ token, children, unitId }, key) => {
    switch (token.type) {
      case 'code_inline':
        return <Text key={key} style={{ fontFamily: 'Consolas', backgroundColor: colors.code }}>{token.content}</Text>;
      case 'math_inline': return <SelectableInlineObject key={key} unitId={unitId}>
        <GuestInlineMath value={token.content} colors={colors} fontSize={fontSize} />
      </SelectableInlineObject>;
      case 'strong_open': return <Text key={key} style={{ fontWeight: '700' }}>{inline(children, colors, fontSize)}</Text>;
      case 'em_open': return <Text key={key} style={{ fontStyle: 'italic' }}>{inline(children, colors, fontSize)}</Text>;
      case 's_open': return <Text key={key} style={{ textDecorationLine: 'line-through' }}>{inline(children, colors, fontSize)}</Text>;
      case 'link_open': return <Text key={key} style={{ color: colors.link }}>{inline(children, colors, fontSize)}</Text>;
      default: return inlineText(token);
    }
  });
}

function codeBlock({ token, nodeId, unitIds }, colors, base, key) {
  const textStyle = { ...base, fontFamily: 'Consolas' };
  const text = token.content.trimEnd();
  const scroll = <ScrollView key={key} horizontal style={{ backgroundColor: colors.code, borderRadius: 5 }}>
    {unitIds?.length ? (
      <SelectableBlock nodeId={nodeId} unitIds={unitIds} style={textStyle} containerStyle={{ padding: 10 }}>{text}</SelectableBlock>
    ) : <Text selectable style={{ ...textStyle, padding: 10 }}>{text}</Text>}
  </ScrollView>;
  return unitIds?.length ? <SelectionViewport key={key}>{scroll}</SelectionViewport> : scroll;
}

function renderBlocks(nodes, colors, sourceState) {
  return nodes.map((node, key) => {
    const { token, children } = node;
    const base = { color: colors.text, fontSize: 15 };
    switch (token.type) {
      case 'inline': return <SelectableBlock key={key} nodeId={node.nodeId} unitIds={node.unitIds} style={base}>
        {inline(children, colors, base.fontSize)}
      </SelectableBlock>;
      case 'heading_open': {
        const fontSize = 26 - Number(token.tag.slice(1)) * 2;
        const heading = children[0];
        return <View key={key} accessible accessibilityRole="header">
          <SelectableBlock nodeId={heading.nodeId} unitIds={heading.unitIds} style={{ ...base, fontSize, fontWeight: '700' }}>
            {inline(heading.children, colors, fontSize)}
          </SelectableBlock>
        </View>;
      }
      case 'paragraph_open': return <View key={key} style={{ marginBottom: 5 }}>{renderBlocks(children, colors, sourceState)}</View>;
      case 'guest_weather': return renderWeatherCard({ node: token.meta, key, styles: { paragraph: base } });
      case 'math_block':
        return <GuestDiagram key={key} markdown={token.content} engine="formula" displayMath dark={colors.dark}
          fallback={codeBlock(node, colors, base, key)} textStyle={base} />;
      case 'code_block':
      case 'fence': {
        const fallback = codeBlock(node, colors, base, key);
        if (!token.meta || (!token.meta.fence_closed && sourceState === 'streaming')) {
          return fallback;
        }
        const source = `${token.markup}${token.info}\n${token.content}`;
        return <GuestDiagram key={key} markdown={source} engine={token.meta.engine} fallback={fallback} textStyle={base} />;
      }
      case 'hr': return <View key={key} style={{ height: 1, backgroundColor: colors.rule }} />;
      case 'blockquote_open':
        return <View key={key} style={{ borderLeftWidth: 3, borderColor: colors.rule, paddingLeft: 10 }}>
          {renderBlocks(children, colors, sourceState)}
        </View>;
      case 'bullet_list_open':
      case 'ordered_list_open': {
        const start = Number(token.attrGet('start') ?? 1);
        return <View key={key}>{children.map((item, index) =>
          <View key={index} style={{ flexDirection: 'row', gap: 8 }}>
            <Text style={base}>{token.type === 'bullet_list_open' ? '•' : `${start + index}.`}</Text>
            <View style={{ flex: 1 }}>{renderBlocks(item.children, colors, sourceState)}</View>
          </View>)}</View>;
      }
      case 'tr_open':
        return <View key={key} style={{ flexDirection: 'row', borderBottomWidth: 1, borderColor: colors.rule }}>
          {renderBlocks(children, colors, sourceState)}
        </View>;
      case 'th_open':
      case 'td_open': return <View key={key} style={{ flex: 1, padding: 4 }}>{renderBlocks(children, colors, sourceState)}</View>;
      default: return <View key={key}>{renderBlocks(children, colors, sourceState)}</View>;
    }
  });
}

export function Supramark({ markdown, sourceState = 'streaming', theme, paddingHorizontal, variant }) {
  const valid = typeof markdown === 'string' && markdown.length <= 64 * 1024 &&
    (sourceState === 'streaming' || sourceState === 'complete') &&
    (paddingHorizontal === undefined || (Number.isFinite(paddingHorizontal) && paddingHorizontal >= 0)) &&
    (variant === undefined || variant === 'error');
  const document = React.useMemo(() => {
    if (!valid) return null;
    const tokens = variant === 'error' ? [{ type: 'inline', children: [{ type: 'text', content: markdown }] }] : parser.parse(markdown, {});
    return prepareGuestMarkdown(tokens);
  }, [valid, variant, markdown]);
  const colors = theme === 'dark'
    ? { dark: true, text: '#f5f5f5', code: '#25262a', rule: '#4e5158', link: '#8eb6ff' }
    : { dark: false, text: '#191a1d', code: '#f0f1f4', rule: '#d3d6dc', link: '#2058ad' };
  if (!document) return <Text>Invalid Markdown source.</Text>;
  return <GuestSelectionDocument key={variant} markdown={markdown} units={document.units}>
    <View style={{ gap: 5, paddingHorizontal }}>{renderBlocks(document.blocks, colors, sourceState)}</View>
  </GuestSelectionDocument>;
}
