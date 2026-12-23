### actrium-runtime

for Android and iOS

#### development

```shell
# iOS
yarn dev

#Android (Pay attention to what needs to be done. Andreau Home Directory)
yarn dev
```

For build and preview instructions for CounterApp, see [ACTR Hub](https://github.com/Actrium/actr-hub/tree/main/counterapp).

#### Discovery assurance

Discovery uses the four protocol `AssuranceResult` names for both nodes and the local application summary.

| Status | Label | Meaning |
| --- | --- | --- |
| `CONTROLLED` | Controlled | The package passed precheck and the running Host was independently verified. |
| `PRECHECK_CONTROLLED` | Precheck Controlled | The package passed precheck. The running Host lacks independent verification. |
| `UNKNOWN` | Unknown | Evidence is inconclusive or a current result is unavailable. |
| `UNCONTROLLED` | Uncontrolled | The policy identifies a risk, such as a possible data exit. |

A signed `UNKNOWN` carries findings such as `NATIVE_RUNTIME`. An unavailable result retains its reason in `unavailableCode` and has no signed validity period. Both appear yellow. Red is reserved for `UNCONTROLLED`. The local summary and the Verifier's application result are shown separately.
