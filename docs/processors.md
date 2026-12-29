# Processors (experimental)

A processor is a program of your own that computes new points from several signals, also of other
connections. Use it when `expression`, `aggregate` and `filter` ([config.md](config.md)) are not
enough. **The protocol is experimental and may change in the next release.** Requirements: FR-D14,
FR-M07. Design: [ADR-0046](adr/0046-processor-plugins.md).

A processor runs like a plugin, so the trust rules of [plugins.md](plugins.md) apply: it is not
sandboxed, and the daemon only runs it from the plugin directory. It can only answer the daemon;
there is no call that writes to a device.

## Config

```yaml
connections:
  - id: press
    # ... connector, asset and the points that are read ...
    processors:
      - id: health
        path: /usr/lib/heptgon/plugins/health.py
        sha256: "..."                       # optional
        settings: { threshold: "80" }
        interval_ms: 1000                   # 100 to 3600000, default 1000
        inputs: [temp, current, "meter:power"]
        outputs:
          - { path: health/score, type: float64 }
          - { path: health/alert, type: bool }
```

The outputs are points of the connection: they have topics, show in the UI, and `expression`,
`aggregate` and `filter` points can use them. Inputs and derived points must not form a circle. A
connection has at most 16 processors, a processor 256 inputs and 64 outputs. A change of this block
restarts the connection. The block is edited in the config file; the web UI keeps it and shows its
output points.

## Behaviour

Once every interval the program gets the last value of each input, with its quality. Changes
between two calls are not seen. Until every input was read once, it is not called.

| Case | Outputs |
|---|---|
| an input is `bad` | `bad`, with the reason of the input; the program is not called |
| an input is `uncertain` | at most `uncertain` |
| no answer within one interval | `bad` (`timeout`) |
| the program ends or cannot be started | `bad` (`comm_failure`) |
| wrong number or type of values | `bad` (`type_mismatch`) |
| a value that is not finite | `bad` (`non_finite`) |

A program that failed is stopped and started again, after 1 s at first and up to 60 s later. Other
points are not delayed. `heptgon_processor_errors_total{connection,processor}` counts failed calls.

## Writing one

In Rust: implement `heptgon_plugin_proto::Process` and call `serve_processor`
(`crates/heptgon-plugin-sample/src/bin`). In another language: serve
`schemas/plugin/heptgon.plugin.v1.proto` on a connection opened to `HEPTGON_PLUGIN_SOCKET`, answer
`Hello` with `process = true`, then `Configure`, `Connect` and `Process`. Exit when standard input
closes.

## Python example

[`examples/processors/health.py`](../examples/processors/health.py) gives the mean of its inputs and
whether it is above `threshold`. It needs `grpcio` for the system Python of the gateway. Make the two
protocol modules once, and install everything where only root can change it:

```
dir=$(mktemp -d)
cp schemas/plugin/heptgon.plugin.v1.proto "$dir/heptgon_plugin_v1.proto"
python3 -m grpc_tools.protoc -I "$dir" --python_out="$dir" --grpc_python_out="$dir" "$dir/heptgon_plugin_v1.proto"
sudo install -m 755 examples/processors/health.py /usr/lib/heptgon/plugins/
sudo install -m 644 "$dir/heptgon_plugin_v1_pb2.py" "$dir/heptgon_plugin_v1_pb2_grpc.py" /usr/lib/heptgon/plugins/
```

`grpc_tools` is in the package `grpcio-tools`, needed only to make the modules. `sha256` checks the
program file only, not the modules beside it.

`grpcio` can only listen, while the protocol has the program connect. The example therefore listens
on a private socket of its own and carries the bytes of the daemon's connection over to it.
