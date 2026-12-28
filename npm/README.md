# Stabia

A coding agent for the terminal, written in Rust, with Microsoft Agent 365 support.

```
npm install -g @stabia/stabia
stabia
```

## 🔥 Hot news

**Stabia 0.1.4 runs on DesireeIA 0.5.0: Qwen4 35B-A3B as a coding agent on a laptop with a 6 GB GPU and 32 GB of
RAM**, nothing sent to a server. Download the model (about 29 GB) from inside Stabia (local models: Windows and Linux x64), then use it:

```text
/localmodels get unsloth/Qwen4-35B-A3B-GGUF UD-IQ3_XXS/Qwen4-35B-A3B-UD-IQ3_XXS-00001-of-00002.gguf
/localmodels use Qwen4-35B-A3B-UD-IQ3_XXS-00001-of-00002.gguf
```

![Qwen4 on a laptop finds a bug, fixes it and runs the tests](https://raw.githubusercontent.com/francescopaolopassaro/Stabia/main/docs/images/local-model.gif)

Windows x64 and Linux x64 are in the package. On macOS (Apple silicon) the program is downloaded at the first run from
the [GitHub release](https://github.com/francescopaolopassaro/Stabia/releases) of the same version, when that release
is published; otherwise use `cargo install stabia-ui --locked`.

Features, screenshots and documentation: <https://github.com/francescopaolopassaro/Stabia>
