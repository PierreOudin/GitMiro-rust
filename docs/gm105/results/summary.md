| probe | 2.39.5 | 2.48.2 | 2.49.0 | 2.49.1 | 2.50.2 |
|---|---|---|---|---|---|
| absent frh=unset fix=0 | - | created -> main | created -> main | created -> main | - |
| absent frh=unset fix=1 | - | - | - | - | - |
| absent frh=create fix=0 | - | created -> main | created -> main | created -> main | - |
| absent frh=create fix=1 | - | - | - | - | - |
| absent frh=warn fix=0 | - | created -> main | created -> main | created -> main | - |
| absent frh=warn fix=1 | - | - | - | - | - |
| absent frh=always fix=0 | - | created -> main | created -> main | created -> main | - |
| absent frh=always fix=1 | - | - | - | - | - |
| absent frh=never fix=0 | - | - | - | - | - |
| absent frh=never fix=1 | - | - | - | - | - |
| present-same frh=unset fix=0 | - | - | - | - | - |
| present-same frh=unset fix=1 | - | - | - | - | - |
| present-same frh=always fix=0 | - | - | - | - | - |
| present-same frh=always fix=1 | - | - | - | - | - |
| different frh=unset fix=0 | - | - | - | - | - |
| different frh=unset fix=1 | - | - | - | - | - |
| different frh=create fix=0 | - | - | - | - | - |
| different frh=create fix=1 | - | - | - | - | - |
| different frh=warn fix=0 | - | - (hint) | - (hint) | - (hint) | - |
| different frh=warn fix=1 | - | - | - | - | - |
| different frh=always fix=0 | - | moved keep -> main | moved keep -> main | moved keep -> main | - |
| different frh=always fix=1 | - | - | - | - | - |
| different frh=never fix=0 | - | - | - | - | - |
| different frh=never fix=1 | - | - | - | - | - |
| only +refs/heads/main:refs/remotes/origin/main fix=0 | - | created -> main | created -> main | created -> main | - |
| only +refs/heads/main:refs/remotes/origin/main fix=1 | - | - | - | - | - |
| only +refs/heads/keep:refs/remotes/origin/keep fix=0 | - | - | - | - | - |
| only +refs/heads/keep:refs/remotes/origin/keep fix=1 | - | - | - | - | - |
| negative+forced fix=0 | - | created -> main | created -> main | created -> main | - |
| negative+forced fix=1 | - | - | - | - | - |
| refused origin/HEAD=absent frh=unset fix=0 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 |
| refused origin/HEAD=absent frh=unset fix=1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 |
| refused origin/HEAD=absent frh=always fix=0 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 |
| refused origin/HEAD=absent frh=always fix=1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 |
| refused origin/HEAD=different frh=unset fix=0 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 |
| refused origin/HEAD=different frh=unset fix=1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 |
| refused origin/HEAD=different frh=always fix=0 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 |
| refused origin/HEAD=different frh=always fix=1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 |
| pull-fetch fix=0 | - | created -> main | created -> main | created -> main | - |
| pull-fetch fix=1 | - | - | - | - | - |
| plain-fetch frh=unset | - | created -> main | created -> main | created -> main | created -> main |
| plain-fetch frh=never | - | - | - | - | - |
| inherited-always fix=0 | - | moved keep -> main | moved keep -> main | moved keep -> main | - |
| inherited-always fix=1 | - | - | - | - | - |
| name=my.remote fix=0 | - | created -> main | created -> main | created -> main | - |
| name=my.remote fix=1 | - | - | - | - | - |
| name=a=b fix=0 | - | created -> main | created -> main | created -> main | - |
| name=a=b fix=1 | - | - | - | - | - |
| name=x.y=z fix=0 | - | created -> main | created -> main | created -> main | - |
| name=x.y=z fix=1 | - | - | - | - | - |
| name=team/fork fix=0 | - | created -> main | created -> main | created -> main | - |
| name=team/fork fix=1 | - | - | - | - | - |
