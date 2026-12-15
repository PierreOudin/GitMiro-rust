# GM-103 — panneau Tags

## Interface livrée

Le panneau Tags est intégré à la barre latérale du dépôt. Il lit le DTO `list_tags`, montre les tags résolus et non résolus, et ouvre une fiche avec type, OID du commit lorsqu’il existe, message et présence d’un bloc de signature. La présence d’armure est libellée comme détection et non comme vérification cryptographique.

La création accepte un nom, un OID de commit, léger ou annoté, un message et un choix de signature. Le backend prépare et lie la confirmation; l’UI n’envoie pas la mutation tant que l’utilisateur n’a pas soumis le formulaire. Le refus de politique ou du signer est affiché et la liste est relue.

La suppression passe par une confirmation distincte, utilise la préparation backend et ne retire que la ref locale. Le dialogue indique que l’objet cible et les autres refs restent intacts.

La navigation sélectionne le filtre d’historique de la ref lorsqu’elle est disponible; elle ne fait pas de checkout. La publication demande le choix explicite d’un remote depuis la fiche d’un tag précis. Le backend revalide l’OID local direct, vérifie que la ref distante est absente, pousse uniquement `refs/tags/<name>` sans force et refuse les collisions.

Les dialogues natifs gardent Escape/Cancel et le focus à leur fermeture; les opérations sont désactivées pendant une mutation ou une synchronisation réseau. Les réponses d’une ancienne lecture ne remplacent pas la liste du dépôt actuellement ouvert.

## Validation

- `npm test`: 67 tests existants réussis.
- `npm run build`: TypeScript et Vite réussis.
- Test backend avec remote bare : seul le tag choisi est publié; une seconde publication en collision et un OID local périmé sont refusés.
- Aucun test E2E visuel manuel de l’application n’est revendiqué ici.
