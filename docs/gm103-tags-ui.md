# GM-103 — panneau Tags: checkout détaché et publication distante

Branche `feat/GM-85-tag-management` (PR #14, draft). Session A: checkout détaché; session B: publication distante sécurisée. Contrats backend: `docs/gm103-tags-backend.md`.

## État des critères

| Critère | État | Preuve |
|---|---|---|
| Focus, clavier, Cancel et Escape | Satisfait | Cancel reçoit le focus (suppression, revue de checkout, chaque étape de publication). Escape suit la convention de l’app (bouton `data-cancel`). E2E: « review focuses Cancel », « Escape cancels the review », « second Escape closes », « the confirmation focuses Cancel and offers no force », « Escape cancels the confirmation without pushing ». |
| Prévisualisation commit cible et annotation | Satisfait | Fiche: type, OID direct, cible, commit, tagger/date, annotation, marqueur de signature non vérifiée, UTF-8 invalide, raison d’indisponibilité. |
| Création depuis le commit sélectionné, politique de signature avant mutation | Satisfait | Assertions E2E locales « creation starts from selected history commit », « creation policy is shown before mutation ». |
| Suppression sur snapshot présenté | Satisfait | Préparation puis confirmation; tests Node (OID remplacé, ref différente); CAS backend. |
| Navigation vers le commit | Satisfait | E2E « navigation selects exact commit without checking out ». |
| Checkout tag détaché avec confirmation, refus dirty/collisions/config | Satisfait (session A) | 12 tests Rust, E2E checkout (12 assertions). |
| Publication distante opt-in sûre | Satisfait (session B) | Action distincte `Publish tag…`; aucun remote présélectionné; préparation locale, observation demandée, confirmation explicite. Pas de bouton Force; rien n’est publié à l’ouverture. E2E « opening the panel selects no remote and contacts no server », « local preparation … without contacting the server », « Cancel before observation … changes nothing ». |
| Destination unique figée, observation sur la push URL, URL multiples et config dangereuse | Satisfait | `Intent::read_tag` + `Transport::capture`; tests Rust `…bound_to_the_tag_the_repository_and_the_transport`, `…stays_pinned_when_a_hook_moves_the_tag_and_redirects_the_remote`, `…refuses_ambiguous_or_unsupported_transports_and_hides_secrets`. E2E: l’observation ne fait que `git-upload-pack` sur la destination figée. |
| Lease vide, refspec exact, aucun autre ref | Satisfait | `<oid>:refs/tags/<name>`, `--force-with-lease=refs/tags/<name>:`. E2E « the lightweight tag is created with its exact OID and no other remote or local ref changes ». |
| Signature tag octet pour octet | Satisfait | Test Rust signé SSH et E2E « the signed annotated tag object arrives byte for byte and its signature verifies on the remote ». |
| Distant identique / différent / concurrence | Satisfait | `already_published` sans push, refus d’un objet différent même sur le même commit, `lease_stale` et `already_up_to_date` (création non revendiquée). Tests Rust + E2E « already published », « refused, never replaced ». |
| Snapshot périmé | Satisfait | Tag déplacé après confirmation: « Tag publication refused before any push … snapshot stale … Prepare the publication again. » (E2E), tests Rust (déplacé, supprimé, URL, dépôt). |
| Créneau réseau partagé, progression, annulation, état distant inconnu et relecture | Satisfait | Mécanismes `SyncActions` réutilisés (`runPush`, `push-progress`, `cancel_fetch`, `onNetwork`); progression textuelle sans pourcentage inventé; `remote_unknown` → bouton `Verify remote` (relecture explicite, aucun retry). Tests Rust annulation, interruption HTTP, créneau partagé, changement de dépôt bloqué; tests Node. |
| Pas de secret exposé | Satisfait | URL masquée (`http://***@…`); E2E « no credential or Windows user name in the DOM »; test Rust HTTP sans fuite d’URL. |
| Rafraîchir tags après fetch/pull/checkout/création/suppression/publication sans perdre le contexte | Satisfait | E2E « after a fetch the tag list and history show a tag created meanwhile; remote tags are not fetched », « after a pull the history shows the new commit and the tag list drops a tag deleted meanwhile », « the UI reports the result and keeps the tag list and history decorations », « UI shows the detached HEAD ». Fetch garde `--no-tags`; l’observation ne rafraîchit rien et n’invalide pas son snapshot; les réponses tardives d’un autre dépôt ou d’une autre opération sont ignorées (epoch). |
| E2E Tauri Windows via CDP/WebView2 | Satisfait | Release Windows réelle, 37/37 (`docs/gm103/evidence/e2e-tags-result.txt`): 10 locales, 12 checkout, 2 refresh, 13 publication; HTTP loopback (`git http-backend`) et deux clones. |
| Git 2.39.5 | Non exécuté | Reporté à GM-104 (exception validée); rien installé. |

## Session B — publication distante (GM-103)

- `src/TagPublish.tsx` (nouveau): panneau dans la fiche du tag. Étapes: choix explicite du remote → `tag_publish_preview` → `push_observe_remote` (sur demande) → `push_validate_confirmation` → `push_confirmed` → résultat, puis `push_recheck_remote` si `remote_unknown`. Affiche nom, type, OID direct, commit, remote et URL masquée, ref distante et refspec, état observé, garantie de non-remplacement. Toute erreur exige une nouvelle préparation. Un changement de dépôt, de tag, d’OID ou de remotes réinitialise le panneau, sauf pendant le push ou l’affichage du résultat.
- `src/tag-publish.ts` (nouveau): arguments IPC (tokens seulement), textes d’observation, de résultat et d’erreur; tests `tests/tag-publish.test.mjs`.
- `src/TagActions.tsx`: bouton `Publish tag…`, désactivé pendant une autre action ou une revue ouverte.
- `src/App.tsx`: `syncNetwork` / `syncFinished` extraits et partagés par `SyncActions` et `TagActions` (même créneau réseau, même rafraîchissement).
- `docs/gm103/e2e-tags.mjs`: serveur `git http-backend` loopback, second clone, clé SSH éphémère, scénarios refresh et publication, racine de fixture neutre (`<lecteur>:\gitmiro-e2e`) sans nom d’utilisateur Windows; clic atomique `clickWhen` (course de rechargement préexistante).
- Captures remplacées par des versions anonymisées (`docs/gm103/evidence/*.png`), nouvelles captures `gm103-publish-prepared-light`, `-published-light`, `-confirm-dark`, `-published-dark`, `-collision`. L’historique Git n’est pas réécrit: les anciennes captures restent dans les commits précédents.

## Session A — checkout détaché (GM-103)

- `src/TagActions.tsx`: action `Checkout tag…`, revue liée à la préparation (focus Cancel, refus affiché, Confirm désactivé hors snapshot), échec persistant dans le panneau (`checkoutFailure`) même si le rafraîchissement des refs réinitialise la fiche.
- `src/tag-actions.ts`: `checkoutConfirmable`, `checkoutHeadLabel` (tests Node).
- `src/App.tsx`: `checkoutTag` exécute `checkout_tag_confirmed` une fois via `runBranchMutation`, puis relit dépôt et branches comme une action de branche.
- `docs/gm103/e2e-tags.mjs`: fixture avec tag annoté `gm103-release` sur le commit précédant HEAD; attente du rechargement qui suit la création (course du driver: ce rechargement réinitialisait la fiche suivante); fermeture des dialogues par leurs propres boutons.

## Modifications de la reprise précédente

- `src/TagActions.tsx`: suppression préparée avant confirmation, OID lié au tag affiché, focus Cancel, détails complets disponibles dans le DTO, invalidation des dialogues sur changement de dépôt.
- `src/TagActions.tsx`, `src/App.tsx`: commit sélectionné dans l’historique proposé comme cible de création; politique de signature affichée après préparation, puis confirmation séparée. Erreur conserve les valeurs du formulaire.
- `push_local_tag` et `tags::publish` ainsi que leur test d’intégration ancien ont été supprimés; la publication passe uniquement par le parcours confirmé de la session B.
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

## Validation observée (session B, publication)

- Frontend Windows: `npm test` — 77 réussis; `npm run build` — réussi.
- Windows Rust: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` — réussis; `cargo test` — 341 réussis, 1 ignoré (dont les 32 tests `push` GM-98/GM-103).
- WSL (Ubuntu, Git 2.43.0, rustc 1.100.1, clone `~/gm103` à `a77398f6`): `cargo fmt --check`, Clippy strict, `cargo test` — 342 réussis, 1 ignoré.
- Build Tauri Release Windows (`npm run tauri build`): MSI et NSIS produits; E2E 37/37 sur `target/release/gitmiro.exe`.
- `git diff --check` — réussi.
- Git 2.39.5: reporté à GM-104.

## Livraison

Critères GM-103 satisfaits; GM-103 passe en `In Review / Quality Gate Not Started`. PR #14 reste draft. Aucune revue globale ni CI finale lancée; validation humaine du rapport GM-103 attendue avant GM-104.
