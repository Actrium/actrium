import React from 'react';

const native = require('react-native');

// Markdown inside a Guest cannot use the host's URL opener or image loader.
// The renderer still owns the Markdown tree, including labels and selection.
module.exports = Object.create(native, {
  Image: {
    value: ({ accessibilityLabel, accessibilityElementsHidden, style }) => (
      accessibilityElementsHidden ? null : <native.Text style={style}>{accessibilityLabel || '[image]'}</native.Text>
    ),
  },
  Linking: { value: { openURL: async () => undefined } },
});
