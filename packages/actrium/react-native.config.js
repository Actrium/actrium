// macOS uses Apple codegen for these explicitly linked renderer pods.
const rendererPod = {
  platforms: process.env.ACTRIUM_MACOS_CODEGEN === '1' ? { android: null } : { android: null, ios: null },
};

module.exports = {
  dependencies: {
    '@goaskaway/graphviz-anywhere-rn': rendererPod,
    '@goaskaway/supramark-d2-native-rn': rendererPod,
    '@goaskaway/supramark-markdown-native-rn': rendererPod,
    '@goaskaway/supramark-mermaid-native-rn': rendererPod,
    '@goaskaway/supramark-plantuml-native-rn': rendererPod,
    'react-native-svg': rendererPod,
    // This runtime is shared by iOS, Android, and macOS. Keep react-native-macos
    // available for Metro's macOS platform resolver, but never autolink or codegen
    // it while CocoaPods/Gradle are configuring the mobile apps.
    'react-native-macos': {
      platforms: {
        android: null,
        ios: null,
      },
    },
    '@react-native-macos/virtualized-lists': {
      platforms: {
        android: null,
        ios: null,
      },
    },
  },
};
