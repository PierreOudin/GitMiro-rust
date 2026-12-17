# GM-103 — panneau Tags (travail en cours)

Branche reprise depuis `0be88bf9615c212f83d2e165c3c1ddf1d46ad215`. GM-103 reste `In Progress`; les changements locaux ci-dessous ne constituent pas une livraison complète.

## État des critères

| Critère | État effectif | Preuve / manque |
|---|---|---|
| Focus, clavier, Cancel et Escape | Satisfait pour suppression et checkout | Cancel reçoit le focus (suppression préparée, revue de checkout). Escape suit la convention de l’app (`App.tsx` presse le bouton `data-cancel`): il annule la revue de checkout, puis un second Escape ferme la fiche; aucune mutation. E2E Windows: assertions « review focuses Cancel », « Escape cancels the review », « second Escape closes ». |
| Prévisualisation commit cible et annotation | Partiel | La fiche expose type, OID directs, cible, commit, tagger/date, annotation, marqueur de signature non vérifiée, UTF-8 invalide et raison d’indisponibilité. |
| Création depuis le commit sélectionné et politique de signature avant mutation | Corrigé dans cette reprise | Le formulaire reprend le commit sélectionné, affiche résumé/OID, exige une étape Review puis une confirmation liée à la préparation. Le driver E2E couvre ces gestes, mais n’a pas encore été exécuté. |
| Suppression sur snapshot présenté | Corrigé dans cette reprise | Préparation avant confirmation; comparaison ref/OID avec l’élément sélectionné; mutation envoie la préparation mémorisée. Les tests Node couvrent OID remplacé et ref différente; le backend utilise son token/CAS. |
| Navigation vers le commit | Corrigé dans cette reprise | L’action sélectionne et met en évidence l’OID final; si absent de l’historique chargé, l’UI le dit explicitement. |
| Publication distante opt-in sûre | **Non satisfait** | Le chemin `push_local_tag` / `tags::publish` qui contournait les confirmations a été supprimé. Le parcours GM-98 tags préparé/observé/confirmé reste à implémenter avant livraison. |
| Destination unique figée, observation push URL, URL multiples et config dangereuse | **Non satisfait** | Aucun transport de tag ne traverse encore `push_transport.rs`; pas de snapshot distant/tag lié au token, lease vide ni test de course distante. |
| Créneau réseau partagé, progression, annulation et état distant inconnu/relecture | **Non satisfait** | Publication retirée de l’IPC; aucun événement, cancel ou recovery tag à tester. |
| Checkout tag détaché avec confirmation | **Satisfait** (`22ac09e4` + suivi) | Action distincte `Checkout tag…` dans la fiche; `Show commit in history` reste en lecture seule. La revue affiche nom exact, ref, type, sujet et OID du commit, branche/HEAD actuelle, passage en detached HEAD et raison de refus; Confirm est désactivé si refus, occupé ou snapshot différent (`checkoutConfirmable`). Toute erreur efface la préparation: nouvelle revue obligatoire. Tag sans commit: bouton désactivé. |
| Checkout sûr, refus dirty/collisions/config non maîtrisée et préservation fichiers/refs | **Satisfait** | `tags::prepare_checkout` / `tags::checkout`: 12 tests Rust (OID/HEAD/index/fichiers/refs réels) et E2E Windows (dirty refusé, tag déplacé refusé, HEAD détachée sur l’OID exact, refs et fichiers non suivis/ignorés préservés). Contrats: `docs/gm103-tags-backend.md`. |
| Signature tag byte-for-byte, concurrence distante, destinations A/B, refs non ciblées | **Non satisfait** | Les tests GM-103 de transport signés et remote bare/HTTP loopback manquent. |
| Rafraîchir tags après fetch/pull/checkout/mutations sans perdre le contexte | **Partiel** | Checkout: même chemin que les actions de branche (`runBranchMutation` puis `showSummary` + `list_branches`): HEAD, branches, historique, index et worktree relus; filtre conservé s’il existe encore, diff ouvert conservé si le fichier reste listé, amend désactivé car HEAD a bougé, brouillon intact. E2E: « UI shows the detached HEAD ». Une erreur de checkout reste affichée même si le rafraîchissement des refs réinitialise le panneau. Fetch/pull: déclencheurs non prouvés par un E2E dédié. |
| E2E Tauri Windows via CDP/WebView2 | **Partiel** | Release Windows réelle + CDP/WebView2: 22 assertions passées (`docs/gm103/evidence/e2e-tags-result.txt`): les 10 assertions locales acquises et 12 assertions checkout (navigation sans changement de HEAD, revue sans mutation, focus Cancel, Cancel, Escape ×2, refus dirty, tag déplacé après revue, confirmation, HEAD détachée sur l’OID exact, fichiers/refs préservés, UI detached). Captures `gm103-checkout-review/dirty/detached.png`. HTTP loopback et publication non couverts (session B). |
| Git 2.39.5 | **Non exécuté** | Docker daemon absent (`dockerDesktopLinuxEngine` introuvable); aucun outil installé. L’exception GM-104 reste applicable. |

## Session A — checkout détaché (GM-103)

- `src/TagActions.tsx`: action `Checkout tag…`, revue liée à la préparation (focus Cancel, refus affiché, Confirm désactivé hors snapshot), échec persistant dans le panneau (`checkoutFailure`) même si le rafraîchissement des refs réinitialise la fiche.
- `src/tag-actions.ts`: `checkoutConfirmable`, `checkoutHeadLabel` (tests Node).
- `src/App.tsx`: `checkoutTag` exécute `checkout_tag_confirmed` une fois via `runBranchMutation`, puis relit dépôt et branches comme une action de branche.
- `docs/gm103/e2e-tags.mjs`: fixture avec tag annoté `gm103-release` sur le commit précédant HEAD; attente du rechargement qui suit la création (course du driver: ce rechargement réinitialisait la fiche suivante); fermeture des dialogues par leurs propres boutons.

## Modifications de la reprise précédente

- `src/TagActions.tsx`: suppression préparée avant confirmation, OID lié au tag affiché, focus Cancel, détails complets disponibles dans le DTO, invalidation des dialogues sur changement de dépôt.
- `src/TagActions.tsx`, `src/App.tsx`: commit sélectionné dans l’historique proposé comme cible de création; politique de signature affichée après préparation, puis confirmation séparée. Erreur conserve les valeurs du formulaire.
- `push_local_tag` et `tags::publish` ainsi que leur test d’intégration ancien ont été supprimés; aucun IPC de publication sans confirmation ne reste enregistré.
- `src/App.tsx` et `src/App.css`: navigation historique par OID de commit et mise en évidence de la ligne chargée.
- `src/tag-actions.ts` et `tests/tag-actions.test.mjs`: comparaison pure du snapshot de suppression, dont le cas de remplacement entre affichage et confirmation.

## Validation observée (session A, checkout)

- Frontend Windows: `npm test` — 72 réussis; `npm run build` — réussi.
- Windows Rust: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` — réussis; `cargo test` — 332 réussis, 1 ignoré.
- WSL (Ubuntu, Git 2.43, rustc 1.100, clone `~/gm103` à `22ac09e4`): `cargo fmt --check`, Clippy strict, `cargo test` — 333 réussis, 1 ignoré.
- Build Tauri Release Windows (`npm run tauri build`): MSI et NSIS produits; E2E 22/22 sur `target/release/gitmiro.exe`.
- `git diff --check` — réussi.
- Git 2.39.5: reporté à GM-104.

## Validation observée (reprise précédente)

- Frontend: `npm test` — 69 réussis; `npm run build` — réussi après les changements de navigation.
- Windows Rust: `cargo fmt --check` et `cargo clippy --all-targets -- -D warnings` — réussis; `cargo test` — 319 réussis, 1 ignoré.
- WSL Rust: `cargo fmt --check`, Clippy strict et `cargo test` — réussis; 320 réussis, 1 ignoré.
- Build Tauri Release Windows: réussi; MSI et NSIS produits. E2E partiel exécuté sur cet exécutable.
- `git diff --check` et syntaxe du driver — réussis; à relancer après les derniers changements de documentation.
- Git 2.39.5: non exécuté. Docker daemon absent (`docker info`: pipe `dockerDesktopLinuxEngine` introuvable); aucun outil installé.

## Livraison

GM-103 reste incomplet (publication distante: session B): PR #14 doit rester draft et Notion `In Progress / Quality Gate Not Started`. Aucune revue globale ni CI finale lancée. Ne passer en In Review qu’après implémentation et validation des critères restants.
