# Fusion sample repositories

Shallow clones in `~/server/fusion-samples/` (outside any git repo). No code is copied into Sotun.
Licence class decides what Fusion may do (see DESIGN.md): `permissive` may feed `generate`,
`copyleft` is analysed and run as an external process only.

| Repo | Commit | Licence | Class | Size | Used for |
|---|---|---|---|---|---|
| [TauricResearch/TradingAgents](https://github.com/TauricResearch/TradingAgents) | 647ae8b | Apache-2.0 | permissive | 13M | F12 benchmark (fake LLM; live deferred: needs paid API keys) |
| [adamcharnock/django-hordak](https://github.com/adamcharnock/django-hordak) | de63cba | MIT | permissive | 5.1M | accounting A (Django, double entry) |
| [dulacp/django-accounting](https://github.com/dulacp/django-accounting) | 2e61776 | MIT | permissive | 872K | accounting B (Django, invoicing) |
| [hamedkhodami/KianmehrGold](https://github.com/hamedkhodami/KianmehrGold) | 0baaddd | MIT | permissive | 34M | gold/jewellery (Django) |
| [w3tecch/express-typescript-boilerplate](https://github.com/w3tecch/express-typescript-boilerplate) | 1772701 | MIT | permissive | 1.1M | small Node/TS app |
| [QuantConnect/Lean](https://github.com/QuantConnect/Lean) | 58c3d0e | Apache-2.0 | permissive | 503M | trading set (C#) |
| [ccxt/ccxt](https://github.com/ccxt/ccxt) | a3b351f | MIT | permissive | 606M | trading set (exchange API) |
| [hummingbot/hummingbot](https://github.com/hummingbot/hummingbot) | 3351ada | Apache-2.0 | permissive | 25M | trading set |
| [jesse-ai/jesse](https://github.com/jesse-ai/jesse) | 58ff14f | MIT (flow note said GPL; the LICENSE file is MIT) | permissive | 130M | trading set |
| [Superalgos/Superalgos](https://github.com/Superalgos/Superalgos) | 9f0fb59 | Apache-2.0 | permissive | 1.5G | trading set (JS) |
| [OpenByteInc/QuantDinger](https://github.com/OpenByteInc/QuantDinger) | e7e9b2b | Apache-2.0 | permissive | 43M | trading set |
| [nautechsystems/nautilus_trader](https://github.com/nautechsystems/nautilus_trader) | ba0018b | LGPL-3.0 | copyleft | 195M | trading set, external process |
| [freqtrade/freqtrade](https://github.com/freqtrade/freqtrade) | 7a4755d | GPL-3.0 | copyleft | 57M | trading set, external process |
| [Drakkar-Software/OctoBot](https://github.com/Drakkar-Software/OctoBot) | fe09c95 | GPL-3.0 | copyleft | 116M | trading set, external process |
| [NoFxAiOS/nofx](https://github.com/NoFxAiOS/nofx) | 65e9037 | AGPL-3.0 | copyleft | 50M | trading set, external process |
| [TraderAlice/OpenAlice](https://github.com/TraderAlice/OpenAlice) | 91a316d | AGPL-3.0 | copyleft | 91M | trading set, external process |

Not covered by the F3 analyzers (Python, TS/JS, PHP): the C# of Lean, the Rust of nautilus_trader
and the Go of nofx.
