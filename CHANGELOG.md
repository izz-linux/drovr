# Changelog

## [0.21.5](https://github.com/izz-linux/drovr/compare/v0.21.4...v0.21.5) (2026-12-28)


### Bug Fixes

* keep agent names readable and make the agent list resizable ([#145](https://github.com/izz-linux/drovr/issues/145)) ([bec6485](https://github.com/izz-linux/drovr/commit/bec64853b510ea40af2700f5c6d998b2a2e746eb))

## [0.21.4](https://github.com/izz-linux/drovr/compare/v0.21.3...v0.21.4) (2026-12-28)


### Bug Fixes

* refuse OpenCode tools unless drovr's permission check is active ([#142](https://github.com/izz-linux/drovr/issues/142)) ([0a8e437](https://github.com/izz-linux/drovr/commit/0a8e4371819a8037eabf6be84c582497d633844c))

## [0.21.3](https://github.com/izz-linux/drovr/compare/v0.21.2...v0.21.3) (2026-12-28)


### Bug Fixes

* run lookups on the configured harness ([#140](https://github.com/izz-linux/drovr/issues/140)) ([489939e](https://github.com/izz-linux/drovr/commit/489939e4bd4ca847d1f747dbe7ea5f3b4afddec6))

## [0.21.2](https://github.com/izz-linux/drovr/compare/v0.21.1...v0.21.2) (2026-12-13)


### Bug Fixes

* recover interrupted and failed runs and take Codex out of experimental ([#136](https://github.com/izz-linux/drovr/issues/136)) ([2db8207](https://github.com/izz-linux/drovr/commit/2db8207348d7bbd58d029b30cb72829f79b8ceb2))

## [0.21.1](https://github.com/izz-linux/drovr/compare/v0.21.0...v0.21.1) (2026-12-08)


### Bug Fixes

* **deps:** update dompurify to 3.5.1 and cookie to 0.18.3 ([#133](https://github.com/izz-linux/drovr/issues/133)) ([a176e53](https://github.com/izz-linux/drovr/commit/a176e533c4f7937a212643387ae6c5e6d538052b))
* unblock self-improvement builds and route PR watcher events ([#131](https://github.com/izz-linux/drovr/issues/131)) ([abee56f](https://github.com/izz-linux/drovr/commit/abee56fce6be8e71c67f0d33d0ed7134d1dc3af6))

## [0.21.0](https://github.com/izz-linux/drovr/compare/v0.20.0...v0.21.0) (2026-12-02)


### Features

* give every agent a context budget and show context next to cost ([#127](https://github.com/izz-linux/drovr/issues/127)) ([082cc9b](https://github.com/izz-linux/drovr/commit/082cc9b53bdbb6d547c29d6acdd5e2513c681c20))
* let every agent run at an effort picked from its model's levels ([#129](https://github.com/izz-linux/drovr/issues/129)) ([499c6fa](https://github.com/izz-linux/drovr/commit/499c6fa8837cd983476e0b41f7650350a4129898))

## [0.20.0](https://github.com/izz-linux/drovr/compare/v0.19.1...v0.20.0) (2026-12-01)


### Features

* let agents hand off quick wins and follow them to a merged PR ([#119](https://github.com/izz-linux/drovr/issues/119)) ([b480327](https://github.com/izz-linux/drovr/commit/b480327c2759359fe457fe63d8ab4fb77e9d9d40))

## [0.19.1](https://github.com/izz-linux/drovr/compare/v0.19.0...v0.19.1) (2026-12-01)


### Bug Fixes

* speed up PR review polls and show their errors ([#117](https://github.com/izz-linux/drovr/issues/117)) ([ca9cec1](https://github.com/izz-linux/drovr/commit/ca9cec12f5a5253f9e6e603ecf9636475afa376a))

## [0.19.0](https://github.com/izz-linux/drovr/compare/v0.18.1...v0.19.0) (2026-11-30)


### Features

* let retros link skills and build drovr changes on a personal key ([#112](https://github.com/izz-linux/drovr/issues/112)) ([fae61b9](https://github.com/izz-linux/drovr/commit/fae61b978541670aa24fdc10f64f3b28f36f09f9))

## [0.18.1](https://github.com/izz-linux/drovr/compare/v0.18.0...v0.18.1) (2026-11-30)


### Bug Fixes

* wake the agent that pushed a PR, not only the ticket's agent ([#113](https://github.com/izz-linux/drovr/issues/113)) ([b270e9a](https://github.com/izz-linux/drovr/commit/b270e9a283ed126ab717e9bd9490f331edbadce4))

## [0.18.0](https://github.com/izz-linux/drovr/compare/v0.17.1...v0.18.0) (2026-11-29)


### Features

* allow Write/Edit by path in permissions.auto_allow ([#106](https://github.com/izz-linux/drovr/issues/106)) ([ff9d5ce](https://github.com/izz-linux/drovr/commit/ff9d5cef01e1eedddc63dc2b92b4892661a03a3e))
* wake agents when a release they wait for is published ([#107](https://github.com/izz-linux/drovr/issues/107)) ([86017ff](https://github.com/izz-linux/drovr/commit/86017ff134e3e29618db13715c9e97bf11dac3e5))


### Bug Fixes

* don't wake on drovr's own Jira changes or tickets with no agent ([#105](https://github.com/izz-linux/drovr/issues/105)) ([41968f2](https://github.com/izz-linux/drovr/commit/41968f2f12f1705a64be3f3115ff63681c63fe1e))

## [0.17.1](https://github.com/izz-linux/drovr/compare/v0.17.0...v0.17.1) (2026-11-24)


### Bug Fixes

* leave retros with no logged cost out of the average ([#102](https://github.com/izz-linux/drovr/issues/102)) ([43f5dae](https://github.com/izz-linux/drovr/commit/43f5daee977b2d5cfd7a108469080c596d216f49))
* show spend by day in Insights ([#103](https://github.com/izz-linux/drovr/issues/103)) ([6e0424d](https://github.com/izz-linux/drovr/commit/6e0424da887406311ec015a78cb957c75441defb))

## [0.17.0](https://github.com/izz-linux/drovr/compare/v0.16.2...v0.17.0) (2026-11-24)


### Features

* back off polling as GitHub's API quota runs low ([#90](https://github.com/izz-linux/drovr/issues/90)) ([8b7f2b8](https://github.com/izz-linux/drovr/commit/8b7f2b8c385b56feeb8a5c2b9d221c9d5c91b287))
* compare models on what became of their PRs ([#99](https://github.com/izz-linux/drovr/issues/99)) ([f17d0db](https://github.com/izz-linux/drovr/commit/f17d0db5d39890797fe9e0b1035636221c53ac40))
* give every theme chart colors ([#97](https://github.com/izz-linux/drovr/issues/97)) ([3a7fa69](https://github.com/izz-linux/drovr/commit/3a7fa695daae356da3a01e1a524761ddd382da60))
* log what every run costs ([#96](https://github.com/izz-linux/drovr/issues/96)) ([22cd6ae](https://github.com/izz-linux/drovr/commit/22cd6ae2afdbc191b8d8e9a7ce7436100f68cb45))
* move retros to Insights and hide covered tickets ([#101](https://github.com/izz-linux/drovr/issues/101)) ([f92f78c](https://github.com/izz-linux/drovr/commit/f92f78c3e1161287bdc4117b8d58f648640df81d))
* show what runs cost in Insights ([#98](https://github.com/izz-linux/drovr/issues/98)) ([6403e64](https://github.com/izz-linux/drovr/commit/6403e6464d242919f4583ed36824053b875bf739))


### Bug Fixes

* record each model's cost and count a model under one name ([#93](https://github.com/izz-linux/drovr/issues/93)) ([a5de86b](https://github.com/izz-linux/drovr/commit/a5de86b86dc91e7cb6e93246eeaa5161d30dbcbb))
* record retros and PR changes on tickets with no live agents ([#92](https://github.com/izz-linux/drovr/issues/92)) ([5c46f25](https://github.com/izz-linux/drovr/commit/5c46f256b1cf49ecc7eb170b22253474de7a8929))
* send builders every unresolved review thread ([#94](https://github.com/izz-linux/drovr/issues/94)) ([cec9296](https://github.com/izz-linux/drovr/commit/cec92965c16317863a006c5cdfe3ecf05b60809b))

## [0.16.2](https://github.com/izz-linux/drovr/compare/v0.16.1...v0.16.2) (2026-11-19)


### Bug Fixes

* list Settings last in the sidebar, after Pipeline ([#88](https://github.com/izz-linux/drovr/issues/88)) ([17a9b45](https://github.com/izz-linux/drovr/commit/17a9b452855a7e402075736b456c4c9b4fa8aa95))

## [0.16.1](https://github.com/izz-linux/drovr/compare/v0.16.0...v0.16.1) (2026-11-19)


### Bug Fixes

* re-offer a dismissed PR when it's posted in a watched channel ([#86](https://github.com/izz-linux/drovr/issues/86)) ([0fce43f](https://github.com/izz-linux/drovr/commit/0fce43f974941d0bf4235c5f0904ce4067eabc5f))

## [0.16.0](https://github.com/izz-linux/drovr/compare/v0.15.1...v0.16.0) (2026-11-19)


### Features

* add a PRs view for PRs waiting on your review ([#85](https://github.com/izz-linux/drovr/issues/85)) ([e85e1b7](https://github.com/izz-linux/drovr/commit/e85e1b7a26c073597d43c979483bdcb71efee79a))


### Bug Fixes

* keep a working PATH when the login shell is slow after a reboot ([#83](https://github.com/izz-linux/drovr/issues/83)) ([d01134d](https://github.com/izz-linux/drovr/commit/d01134d5e34b6f23f58edf58af1f03a66ac1551c))

## [0.15.1](https://github.com/izz-linux/drovr/compare/v0.15.0...v0.15.1) (2026-11-19)


### Bug Fixes

* install the drovr CLI on your PATH from the app ([#81](https://github.com/izz-linux/drovr/issues/81)) ([d1a3f46](https://github.com/izz-linux/drovr/commit/d1a3f460de3cc2e9cc5accc4e3b64269afe12488))

## [0.15.0](https://github.com/izz-linux/drovr/compare/v0.14.1...v0.15.0) (2026-11-19)


### Features

* add gold lettering themes ([#74](https://github.com/izz-linux/drovr/issues/74)) ([5ddf2b5](https://github.com/izz-linux/drovr/commit/5ddf2b5ff7ad48546819670dec06789386d3bd3e))
* add standing instructions to every agent's system prompt ([#76](https://github.com/izz-linux/drovr/issues/76)) ([ce8f7ae](https://github.com/izz-linux/drovr/commit/ce8f7ae97a1503dd963451d0db798836e43c8127))
* archive old plans and prune resolved Inbox items ([#78](https://github.com/izz-linux/drovr/issues/78)) ([676fc4c](https://github.com/izz-linux/drovr/commit/676fc4c2e356f0fbc4c23ff183d688582d212f0c))
* offer PRs from Slack and team review requests to a read-only reviewer ([#79](https://github.com/izz-linux/drovr/issues/79)) ([988b06b](https://github.com/izz-linux/drovr/commit/988b06b35eb7bc76f018cce2d5ecb9ae14b45bf6))


### Bug Fixes

* wake on green CI and flag PRs waiting on review ([#75](https://github.com/izz-linux/drovr/issues/75)) ([d2e2204](https://github.com/izz-linux/drovr/commit/d2e2204eabf20bd92eca503b316101983366d2e0))

## [0.14.1](https://github.com/izz-linux/drovr/compare/v0.14.0...v0.14.1) (2026-11-18)


### Bug Fixes

* wrap code blocks in agent messages instead of scrolling them ([#72](https://github.com/izz-linux/drovr/issues/72)) ([a800ac7](https://github.com/izz-linux/drovr/commit/a800ac7989be0875333674fcab03f88057800a77))

## [0.14.0](https://github.com/izz-linux/drovr/compare/v0.13.0...v0.14.0) (2026-11-17)


### Features

* show herdr agents' sessions like headless ones ([#64](https://github.com/izz-linux/drovr/issues/64)) ([c51a9aa](https://github.com/izz-linux/drovr/commit/c51a9aaa2b9c72a01e32732fc4e47cbab329f0b5))


### Bug Fixes

* let OpenCode agents edit the plans folder without asking ([#70](https://github.com/izz-linux/drovr/issues/70)) ([ed7f286](https://github.com/izz-linux/drovr/commit/ed7f2869806b2729ff9fd3f47068c10a5758fa8c))

## [0.13.0](https://github.com/izz-linux/drovr/compare/v0.12.0...v0.13.0) (2026-11-17)


### Features

* pair build agents with a reviewer ([#68](https://github.com/izz-linux/drovr/issues/68)) ([87f37b7](https://github.com/izz-linux/drovr/commit/87f37b7d1b538c442458e2f56047afb197468616))

## [0.12.0](https://github.com/izz-linux/drovr/compare/v0.11.3...v0.12.0) (2026-11-17)


### Features

* add OpenCode as an agent harness ([#63](https://github.com/izz-linux/drovr/issues/63)) ([e4d84bc](https://github.com/izz-linux/drovr/commit/e4d84bccaed118303204c9c27294107e3dd45fe9))

## [0.11.3](https://github.com/izz-linux/drovr/compare/v0.11.2...v0.11.3) (2026-11-15)


### Bug Fixes

* dispatch tickets from the phone page's Pipeline ([#54](https://github.com/izz-linux/drovr/issues/54)) ([d741caf](https://github.com/izz-linux/drovr/commit/d741caf9f92820f7c432827798829e5ee19ac93f))

## [0.11.2](https://github.com/izz-linux/drovr/compare/v0.11.1...v0.11.2) (2026-11-15)


### Bug Fixes

* show the Pipeline on the phone page instead of the message bus ([#52](https://github.com/izz-linux/drovr/issues/52)) ([500b17a](https://github.com/izz-linux/drovr/commit/500b17aa9771bc35b99c940b34e04634f1a61fc9))

## [0.11.1](https://github.com/izz-linux/drovr/compare/v0.11.0...v0.11.1) (2026-11-12)


### Bug Fixes

* give the phone page drovr's icon on the Home Screen ([#50](https://github.com/izz-linux/drovr/issues/50)) ([7ad014e](https://github.com/izz-linux/drovr/commit/7ad014e728156f9063771541b030a1d7c1ab0e63))

## [0.11.0](https://github.com/izz-linux/drovr/compare/v0.10.3...v0.11.0) (2026-11-11)


### Features

* serve a phone page with push notifications and optional HTTPS ([#48](https://github.com/izz-linux/drovr/issues/48)) ([50749e3](https://github.com/izz-linux/drovr/commit/50749e37975b3f40f160c31adf6db2839f6949d5))

## [0.10.3](https://github.com/izz-linux/drovr/compare/v0.10.2...v0.10.3) (2026-11-06)


### Bug Fixes

* track herdr agent costs and runs ([#38](https://github.com/izz-linux/drovr/issues/38)) ([3fe1588](https://github.com/izz-linux/drovr/commit/3fe158851be48ddfc2bfebaafdd263515897ffb1))

## [0.10.2](https://github.com/izz-linux/drovr/compare/v0.10.1...v0.10.2) (2026-11-06)


### Bug Fixes

* focus an agent's live herdr pane instead of opening a second session ([#34](https://github.com/izz-linux/drovr/issues/34)) ([56011e9](https://github.com/izz-linux/drovr/commit/56011e98fe744d631057918b84d086446a207682))
* open herdr panes when drovr isn't started from one ([#33](https://github.com/izz-linux/drovr/issues/33)) ([75c720d](https://github.com/izz-linux/drovr/commit/75c720dffe6c9497d35114d69c9266ee90183246))
* start each herdr agent in its own tab and wait for its shell ([#37](https://github.com/izz-linux/drovr/issues/37)) ([78ab7e9](https://github.com/izz-linux/drovr/commit/78ab7e9bd18f6100f1c334de37fbde6461ebb18a))

## [0.10.1](https://github.com/izz-linux/drovr/compare/v0.10.0...v0.10.1) (2026-11-05)


### Bug Fixes

* keep report unread state when a folder differs by case or a file is gone ([#30](https://github.com/izz-linux/drovr/issues/30)) ([703e3c1](https://github.com/izz-linux/drovr/commit/703e3c188aa45b35ccec6d88aa39140c5bf8d1ff))
* preview pushes to a URL and gh pr create --repo ([#31](https://github.com/izz-linux/drovr/issues/31)) ([3a6acf3](https://github.com/izz-linux/drovr/commit/3a6acf34a32a3637a88eb47f225c09f09a490f7a))

## [0.10.0](https://github.com/izz-linux/drovr/compare/v0.9.1...v0.10.0) (2026-11-05)


### Features

* show a push's diff in the inbox ([#28](https://github.com/izz-linux/drovr/issues/28)) ([fcbc49d](https://github.com/izz-linux/drovr/commit/fcbc49d87e82a1ee23527368883fb0cf12574681))

## [0.9.1](https://github.com/izz-linux/drovr/compare/v0.9.0...v0.9.1) (2026-11-04)


### Bug Fixes

* share memory only from a folder you set in memory.dir ([#26](https://github.com/izz-linux/drovr/issues/26)) ([0c6e9d1](https://github.com/izz-linux/drovr/commit/0c6e9d1a3649305aff77da4726d056509ad77b77))

## [0.9.0](https://github.com/izz-linux/drovr/compare/v0.8.2...v0.9.0) (2026-11-04)


### Features

* share one Claude Code memory across agents, written by leads ([#24](https://github.com/izz-linux/drovr/issues/24)) ([ef9fbaa](https://github.com/izz-linux/drovr/commit/ef9fbaaa747aa0ee94a1ed093fd4a40489b3517f))
* show retro history in the picker and tell each retro what you decided before ([#23](https://github.com/izz-linux/drovr/issues/23)) ([ef007c7](https://github.com/izz-linux/drovr/commit/ef007c7058bb2666e987157e07b00b8db2a21a73))

## [0.8.2](https://github.com/izz-linux/drovr/compare/v0.8.1...v0.8.2) (2026-11-04)


### Bug Fixes

* run a retro's agent in its own folder when worktrees are on ([#21](https://github.com/izz-linux/drovr/issues/21)) ([f348731](https://github.com/izz-linux/drovr/commit/f348731a5b67b6df36e5d4808169ebbabb19cb45))

## [0.8.1](https://github.com/izz-linux/drovr/compare/v0.8.0...v0.8.1) (2026-11-04)


### Bug Fixes

* keep checking open PRs the GitHub search stops returning ([#19](https://github.com/izz-linux/drovr/issues/19)) ([8c62ca4](https://github.com/izz-linux/drovr/commit/8c62ca4ee915efea5b50ddd7c7baedf517dcd57e))

## [0.8.0](https://github.com/izz-linux/drovr/compare/v0.7.0...v0.8.0) (2026-11-03)


### Features

* agents query Datadog with pup, with read-only commands approved automatically ([106cb21](https://github.com/izz-linux/drovr/commit/106cb21e41be428745dc50601ab720f120a8442f))
* pick the model when starting an agent, a group's lead or a dispatched ticket ([106cb21](https://github.com/izz-linux/drovr/commit/106cb21e41be428745dc50601ab720f120a8442f))
* workers a lead starts without asking run on the lead's model, and the Spawn card takes a model ([106cb21](https://github.com/izz-linux/drovr/commit/106cb21e41be428745dc50601ab720f120a8442f))


### Bug Fixes

* republishing a report replaces every copy of it, whichever agent published it ([106cb21](https://github.com/izz-linux/drovr/commit/106cb21e41be428745dc50601ab720f120a8442f))
* the Inbox lists items oldest first, so new ones don't jump the queue ([106cb21](https://github.com/izz-linux/drovr/commit/106cb21e41be428745dc50601ab720f120a8442f))
* the Reports view remembers which folders are collapsed ([106cb21](https://github.com/izz-linux/drovr/commit/106cb21e41be428745dc50601ab720f120a8442f))

## [0.7.0](https://github.com/izz-linux/drovr/compare/v0.6.0...v0.7.0) (2026-10-31)


### Features

* show the copyright and license in About drovr, and link the repo from Help ([#11](https://github.com/izz-linux/drovr/issues/11)) ([050d09c](https://github.com/izz-linux/drovr/commit/050d09c7df71a400ed23d41690c53bdd5a5edfab))

## [0.6.0](https://github.com/izz-linux/drovr/compare/v0.5.0...v0.6.0) (2026-10-31)


### Features

* open the newest unread report when you go to Reports ([#7](https://github.com/izz-linux/drovr/issues/7)) ([916be9e](https://github.com/izz-linux/drovr/commit/916be9e32d6718d9e49d8a7d965b801bddad016a))


### Bug Fixes

* upgrade to SvelteKit 3 for its security fixes ([#5](https://github.com/izz-linux/drovr/issues/5)) ([be46fed](https://github.com/izz-linux/drovr/commit/be46fed14b4ed9d32bbef23f2ddfac113861b27d))

## Changelog
