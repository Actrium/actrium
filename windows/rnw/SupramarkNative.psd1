@{
    Modules = @(
        @{ Package = 'supramark-markdown-native-rn'; Provider = 'SupramarkMarkdownNative'; Runtime = 'supramark_markdown_native.dll' }
        @{ Package = 'supramark-d2-native-rn'; Provider = 'SupramarkD2Native'; Runtime = 'supramark_d2_native.dll' }
        @{ Package = 'supramark-mermaid-native-rn'; Provider = 'SupramarkMermaidNative'; Runtime = 'supramark_mermaid_native.dll' }
        @{ Package = 'supramark-plantuml-native-rn'; Provider = 'SupramarkPlantumlNative'; Runtime = 'supramark_plantuml_native.dll' }
        @{ Package = 'graphviz-anywhere-rn'; Provider = 'GraphvizNative'; Runtime = 'graphviz_api.dll' }
    )
}
