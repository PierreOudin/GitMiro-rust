# GM-98 · Push confirmé dans le backend Rust

L’opération concerne la branche locale courante et une seule ref distante
`refs/heads/…`. Le frontend choisit les paramètres avant l’observation.
Rust conserve ensuite l’intention, l’OID source, la ref distante observée
et le transport exact jusqu’à l’exécution. Le [bilan des jalons B et C](gm98/progress.md)
détaille le gel des destinations et la preuve d’ascendance.

## Contrat IPC

| Commande | Données et résultat |
| --- | --- |
| `push_local_preview(path, request)` | `request` contient `remote`, `destination`, `mode` et `set_upstream`. Requête locale, retourne un jeton d’aperçu. |
| `push_observe_remote(path, previewToken, operationId)` | Interroge la ref exacte à la destination figée. Retourne l’OID annoncé, l’absence ou un échec d’observation. Retourne un jeton de confirmation et le graphe si l’opération est vérifiable. |
| `push_validate_confirmation(path, confirmationToken, typedDestination?)` | Revalide le snapshot en lecture seule. La saisie en mode `force_with_lease` correspond exactement au nom de branche sous `refs/heads/`. |
| `push_confirmed(path, confirmationToken, typedDestination?, operationId)` | Revalide puis consomme le jeton et lance le push. Retourne le résultat distant et, séparément, les résultats des étapes locales. |
| `push_recheck_remote(path, verificationToken, operationId)` | Après un résultat incertain, interroge la ref à la destination du push, même si les URL configurées ont changé depuis. Compare l’observation avec l’ancien état et l’OID source. |
| `cancel_fetch(operationId)` | Annule une opération réseau par son identifiant, y compris un push ou une vérification. |

`push_confirmed` accepte les mêmes refus typés que la validation, dont
`snapshot_stale`, `confirmation_mismatch` et `security_refusal`. Les
`outcome` du rapport d’exécution sont `already_up_to_date`,
`fast_forwarded`, `published`, `force_with_lease_succeeded`,
`lease_stale`, `non_fast_forward`, `hook_rejected`, `server_rejected`,
`cancelled_before_launch` et `remote_unknown`. Le rapport inclut le refspec
exact, la destination masquée, l’état distant attendu et, en cas d’incertitude,
une catégorie et un jeton de vérification. Les sorties brutes Git, SSH,
HTTP et des hooks restent dans le backend.

`push-progress` indique `preparing`, `transferring`,
`updating_local_state` ou `finished`, l’identifiant d’opération et
`cancellable`. Le créneau réseau empêche un fetch, un pull ou un autre push
concurrent. L’application bloque les mutations de l’index, des branches et
des remotes et le changement de dépôt jusqu’au résultat du push. La phase
réseau libère le verrou de mutation pour laisser les lectures et
l’annulation disponibles.

## Écriture distante

Avant le lancement, Rust revalide le dépôt, la branche source et son OID,
le transport capturé et le graphe. Git reçoit le refspec
`<OID source>:refs/heads/<destination>` et une
`--force-with-lease=refs/heads/<destination>:<OID observé>`, ou une valeur
attendue vide si la branche est absente. La preuve d’ascendance reste
obligatoire en mode normal. La lease ne s’appuie jamais sur une ref de suivi.
La commande désactive l’ajout automatique de tags,
la récursion des sous-modules, la négociation push et la signature du push.
Les politiques de signature actives ou `if-asked` sont refusées à la
préparation. La configuration isolée écarte les options de push serveur,
les refspecs configurés et les choix implicites de remote ou d’upstream.

Git compare parfois les OID avant de contrôler la lease. Un résultat
« déjà à jour » avec un état distant attendu différent est donc rapporté
comme une lease périmée. Git a constaté que l’OID source était déjà présent
et n’a effectué aucune écriture. Si le client a été interrompu après
lancement, ou si le retour Git est incomplet, le résultat reste incertain.
La vérification explicite rapporte `matches_source`, `matches_previous`
ou `different`. Ces valeurs décrivent l’état au moment de la lecture et
ne permettent pas d’attribuer un changement au push interrompu. Il n’y a
aucune relance automatique. Le jeton de vérification reste lié au dépôt
ouvert et au dernier push dont le résultat est incertain.

## Hooks et suivi local

Le hook temporaire est lancé par Git à l’étape `pre-push`. Il appelle le
hook capturé avec les arguments et stdin Git d’origine, en retrouvant
le worktree et la configuration du dépôt réel. Un refus arrête ce push.
Le hook et ses programmes restent dans la frontière de confiance de Git.
Une modification de configuration par un hook ne peut pas rediriger le
processus Git parent, dont le transport est déjà figé. Le relais utilise
l’entrée standard Git même avec Git 2.39.5, où `git hook run` ne propose
pas `--to-stdin`. [Git 2.39.5, builtin hook](https://github.com/git/git/blob/v2.39.5/builtin/hook.c)

Une réussite distante déclenche la mise à jour de la ref de suivi avec
comparaison de son ancien OID, si son mapping est sûr et si le fetch possède
une seule URL effective, identique à celle du push. Des URL distinctes
peuvent représenter des dépôts différents, même lorsque leurs branches
portent les mêmes noms. Le rapport indique alors le report du suivi et de
l’upstream demandé. Le backend revalide la branche et le mapping avant de
configurer l’upstream opt-in. Une ref de suivi ou un upstream local non
confirmé ne change jamais le résultat distant.

## Écarts Kotlin et limites

Le backend exige une observation et une confirmation explicites avant
chaque écriture. La publication sans upstream demande un remote et une
destination. L’upstream reste opt-in. La réécriture exige la saisie de la
branche et une lease explicite, et expose les commits perdus depuis cette
branche. Les protections côté serveur et les hooks s’appliquent.

GitMiro isole la sélection de l’URL, ses réécritures et la configuration
locale du client Git pour le transport. Le DNS, SSH, le système de fichiers,
les credential helpers, hooks, proxies et le routage côté serveur restent
dans la frontière de confiance de Git. Le serveur doit associer
`upload-pack` et `receive-pack` au même dépôt pour l’URL choisie.
Un programme externe peut modifier le dépôt réel pendant le push. Le
refspec continue d’utiliser l’OID confirmé, et l’étape locale est omise si
le backend constate un changement du snapshot. La mise à jour locale et la
réception serveur sont deux opérations distinctes.
