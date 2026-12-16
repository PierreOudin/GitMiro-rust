# GM-103 — panneau Tags (travail en cours)

Branche reprise depuis `0be88bf9615c212f83d2e165c3c1ddf1d46ad215`. GM-103 reste `In Progress`; les changements locaux ci-dessous ne constituent pas une livraison complète.

## État des critères

| Critère | État effectif | Preuve / manque |
|---|---|---|
| Focus, clavier, Cancel et Escape | Partiel | `TagActions.tsx`: Cancel de suppression préparée reçoit le focus; Escape ferme le dialogue sans mutation. Test E2E Windows dédié absent. |
| Prévisualisation commit cible et annotation | Partiel | La fiche expose type, OID directs, cible, commit, tagger/date, annotation, marqueur de signature non vérifiée, UTF-8 invalide et raison d’indisponibilité. |
| Création depuis le commit sélectionné et politique de signature avant mutation | Corrigé dans cette reprise | Le formulaire reprend le commit sélectionné, affiche résumé/OID, exige une étape Review puis une confirmation liée à la préparation. Le driver E2E couvre ces gestes, mais n’a pas encore été exécuté. |
| Suppression sur snapshot présenté | Corrigé dans cette reprise | Préparation avant confirmation; comparaison ref/OID avec l’élément sélectionné; mutation envoie la préparation mémorisée. Les tests Node couvrent OID remplacé et ref différente; le backend utilise son token/CAS. |
| Navigation vers le commit | Corrigé dans cette reprise | L’action sélectionne et met en évidence l’OID final; si absent de l’historique chargé, l’UI le dit explicitement. |
| Publication distante opt-in sûre | **Non satisfait** | Le chemin `push_local_tag` / `tags::publish` qui contournait les confirmations a été supprimé. Le parcours GM-98 tags préparé/observé/confirmé reste à implémenter avant livraison. |
| Destination unique figée, observation push URL, URL multiples et config dangereuse | **Non satisfait** | Aucun transport de tag ne traverse encore `push_transport.rs`; pas de snapshot distant/tag lié au token, lease vide ni test de course distante. |
| Créneau réseau partagé, progression, annulation et état distant inconnu/relecture | **Non satisfait** | Publication retirée de l’IPC; aucun événement, cancel ou recovery tag à tester. |
| Checkout tag détaché avec confirmation | **Absent** | Aucun flux de préparation/confirmation du checkout tag n’est enregistré. |
| Checkout sûr, refus dirty/collisions/config non maîtrisée et préservation fichiers/refs | **Non satisfait** | Pas de commande tag checkout ni test d’effets HEAD/index/worktree/refs. |
| Signature tag byte-for-byte, concurrence distante, destinations A/B, refs non ciblées | **Non satisfait** | Les tests GM-103 de transport signés et remote bare/HTTP loopback manquent. |
| Rafraîchir tags après fetch/pull/checkout/mutations sans perdre le contexte | **Partiel** | Liste relue au changement de refs d’historique et à la réouverture; conservation brouillon/filtre/diff/amend et tous les déclencheurs ne sont pas prouvés. |
| E2E Tauri Windows via CDP/WebView2 | **Partiel** | Release Windows réelle + CDP/WebView2: 10 assertions passées pour création sélectionnée, politique, absence d’effet distant, navigation, focus/confirmation suppression et refus de signature. Captures clair/sombre dans `docs/gm103/evidence/`. HTTP loopback, publication et checkout ne sont pas couverts. |
| Git 2.39.5 | **Non exécuté** | Docker daemon absent (`dockerDesktopLinuxEngine` introuvable); aucun outil installé. L’exception GM-104 reste applicable. |

## Modifications de cette reprise

- `src/TagActions.tsx`: suppression préparée avant confirmation, OID lié au tag affiché, focus Cancel, détails complets disponibles dans le DTO, invalidation des dialogues sur changement de dépôt.
- `src/TagActions.tsx`, `src/App.tsx`: commit sélectionné dans l’historique proposé comme cible de création; politique de signature affichée après préparation, puis confirmation séparée. Erreur conserve les valeurs du formulaire.
- `push_local_tag` et `tags::publish` ainsi que leur test d’intégration ancien ont été supprimés; aucun IPC de publication sans confirmation ne reste enregistré.
- `src/App.tsx` et `src/App.css`: navigation historique par OID de commit et mise en évidence de la ligne chargée.
- `src/tag-actions.ts` et `tests/tag-actions.test.mjs`: comparaison pure du snapshot de suppression, dont le cas de remplacement entre affichage et confirmation.

## Validation observée

- Frontend: `npm test` — 69 réussis; `npm run build` — réussi après les changements de navigation.
- Windows Rust: `cargo fmt --check` et `cargo clippy --all-targets -- -D warnings` — réussis; `cargo test` — 319 réussis, 1 ignoré.
- WSL Rust: `cargo fmt --check`, Clippy strict et `cargo test` — réussis; 320 réussis, 1 ignoré.
- Build Tauri Release Windows: réussi; MSI et NSIS produits. E2E partiel exécuté sur cet exécutable.
- `git diff --check` et syntaxe du driver — réussis; à relancer après les derniers changements de documentation.
- Git 2.39.5: non exécuté. Docker daemon absent (`docker info`: pipe `dockerDesktopLinuxEngine` introuvable); aucun outil installé.

## Livraison

GM-103 reste incomplet: PR #14 doit rester draft et Notion `In Progress / Quality Gate Not Started`. Aucune revue globale ni CI finale lancée. Ne passer en In Review qu’après implémentation et validation des critères restants.
