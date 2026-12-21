### actrium-runtime

for Android and iOS

#### development

```shell
# iOS
yarn dev

#Android (注意需要在 安卓宿主目录)
yarn dev
```

CounterApp 的构建和预览说明见 [ACTR Hub](https://github.com/Actrium/actr-hub/tree/main/counterapp).

#### 发现页的隐私核验结果

节点和应用本地汇总统一使用协议 `AssuranceResult` 的四个名称。

| 状态 | 中文名称 | 含义 |
| --- | --- | --- |
| `CONTROLLED` | 受控 | 包权限预检通过，运行中的 Host 也通过了独立验证。 |
| `PRECHECK_CONTROLLED` | 预检受控 | 包权限预检通过，运行中的 Host 尚未经过独立验证。 |
| `UNKNOWN` | 未知 | 证据不足，或暂时无法获得有效结论。 |
| `UNCONTROLLED` | 不受控 | 策略已识别出风险，例如存在可能的数据外流途径。 |

已签名的 `UNKNOWN` 可通过核验原因说明情况，例如 `NATIVE_RUNTIME`。未取得有效结论时，客户端用 `unavailableCode` 保留原因，没有签名有效期。两者都显示黄色。只有 `UNCONTROLLED` 显示红色。应用本地汇总与 Verifier 的应用级结论分开展示。
