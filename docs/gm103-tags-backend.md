# GM-103 — contrats backend publication et checkout

## État

Ce document décrit les garanties requises; le transport de tags n’est pas encore implémenté. Le chemin actuel `tags::publish` / `push_local_tag` n’est pas équivalent à GM-98 et ne doit pas servir de solution finale.

## Publication distante requise

La publication doit s’appuyer sur `push_transport.rs`, `push.rs` et `push_execute.rs`, avec le même créneau réseau, le même suivi de progression et la même annulation que Fetch/Pull/Push. La préparation fige le dépôt, le remote choisi, l’unique destination push résolue, la ref tag et son OID direct. L’observation utilise uniquement cette destination, en lecture seule, et cible exactement `refs/tags/<name>`.

Après observation, Rust conserve un token lié au snapshot. La confirmation ne reçoit aucun paramètre redéfinissant le remote, la destination, le refspec ou l’OID. Le refspec d’écriture utilise `<confirmed_tag_oid>:refs/tags/<name>` et une lease explicite vide. Une cible absente est confirmable; une cible identique est déjà publiée et ne doit pas provoquer d’écriture; une cible différente est refusée. Une réponse incertaine garde le transport confirmé pour une relecture explicite sans retry.

La résolution doit reprendre les refus GM-98 des destinations multiples et des configurations mirror, push options, receive-pack personnalisé, signature push ou transport ambigu. La destination affichée est masquée; les DTO et événements ne contiennent aucun secret.

## Checkout détaché requis

La préparation doit lier le dépôt, HEAD, la ref/OID direct du tag et le commit final pelé. Le dialogue nomme l’OID exact et annonce le detached HEAD. Après confirmation, le backend relit les snapshots, refuse index/worktree modifiés, collisions et opérations incompatibles, puis bascule sur l’OID confirmé sans force, reset, stash, nettoyage de fichiers ou récursion des sous-modules. Ignorés et non suivis restent protégés; sparse checkout, worktree et index masqué doivent être refusés tant qu’ils ne sont pas maîtrisés.

Le checkout réutilise les gardes de `branches.rs`, mais ne crée ni branche ni ref. Le résultat doit relire HEAD, index, worktree et état detached même si Git ou un hook retourne une erreur après une bascule.

## Preuves manquantes

À ajouter avant GM-103 In Review: tests Rust sur OID/ref réels, config distante dangereuse, lease et concurrence, signatures de tags byte-for-byte, annulation et état inconnu; checkout détaché avec état sale/propre et préservation de refs/fichiers; E2E Windows CDP/WebView2 via `docs/gm103/e2e-tags.mjs`.
