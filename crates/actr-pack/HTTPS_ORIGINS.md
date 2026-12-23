# HTTPS origin grants

A Privacy Contract v4 terminal can authorize one HTTPS origin. Declare the
origin without a path, query, credentials or fragment. Declare `net.https`
in the package capabilities. The role must refer to the current release.

```toml
[privacy_contract]
schema_version = 4
release_id = "example.org/search@1.0.0"

[[privacy_contract.actr_role]]
role = "search"
actr_type = "example.org/search@1.0.0"

[[privacy_contract.terminal]]
source = "search"
alias = "catalog"
origin = "https://search.example.org"
required = true
data_classes = ["private"]
```

Use `Context::https_exchange` in an OCI guest. Supply the alias, an absolute
URL, the HTTP method, an optional text content type and body. Leave the
legacy query field empty. The Host canonicalizes the URL and compares its
scheme, DNS hostname and effective port to the signed origin. The transport
allows HTTPS on port 443, checks all resolved addresses, pins DNS results
for the connection, disables proxies and does not follow redirects.
HTTP tunnels and arbitrary headers are unsupported. The existing invocation
deadline, cancellation, concurrency limit and request budget apply. An
origin response is bounded to 1 MiB. Non-success responses return status
and content type with an empty body.

Granting an origin permits reads and writes to **every path** on that origin.
It does not grant subdomains or credentials. Keep credentialed APIs on a
separate fixed endpoint with a deployment binding. The Host never injects
a credential for an origin exchange.

Managed deployments derive the normalized origin, a reserved `*` method
marker and the data classes from the signed archive. The marker represents
scope and cannot be declared as a method on a legacy endpoint. For a file
deployment the corresponding grant uses URL `https://search.example.org/`
and method `*`. Fixed or parameterized GET grants cannot authorize this call.
Existing exact endpoints and v3 query policies keep their original semantics.
