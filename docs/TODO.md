# TODO

Liste des améliorations du projet, commencée lors de l'analyse d'août 2026 et
mise à jour en décembre 2026. Les items sont groupés par thème.

## Bugs / incohérences

- [x] Ajouter un fichier `LICENSE` à la racine (le packaging/aur/PKGBUILD déclare GPL-3.0 mais aucun fichier ne l'accompagne)
- [x] Mettre à jour le README : supprimer les références à `npm run build:css` et `npm run postinstall` (scripts absents du `frontend/package.json`) et à l'AppImage (plus dans les targets de `tauri.conf.json`)
- [x] Ajouter l'entrée v1.4.3 dans les notes de version (aujourd'hui `CHANGELOG.md`)
- [x] Retirer les `eprintln!` de debug laissés dans `crates/core/src/compiler/compile.rs` (cursor_jump, resolve_click)
- [x] Supprimer le dossier vide `crates/build-all/` (pas de Cargo.toml, pas membre du workspace)
- [x] Remplacer les `.expect("Failed to initialise … DB")` du setup (`crates/app/src/main.rs`) par une gestion d'erreur propre avec message utilisateur
- [x] Export de PDF : `.pdf` non appliqué à la fin du fichier (l'utilisateur entre le nom du fichier et `.pdf` est ajouté automatiquement, sauf s'il l'a déjà tapé)
- [x] Bug: image mise à jour sur le disque (générée par un script Python) mais preview qui continue d'afficher l'ancienne image
  - Corrigé en septembre 2026 : le monde Typst persistant servait les fichiers importés depuis son cache sans vérifier le disque. Chaque fichier en cache est maintenant comparé au disque (taille, date et un échantillon du contenu) une fois par compilation, et le preview recompile aussi au focus de la fenêtre.
- [x] Bug: resize du split dans la main window : clic bloqué (obligé de glisser le curseur vers la toolbar pour pouvoir redimensionner)
  - Corrigé en septembre 2026 : l'iframe du preview capturait les événements souris pendant le drag. Une classe `resizing` sur `<body>` désactive son hit-testing (`pointer-events: none`) le temps du drag, et le drag est annulé si la fenêtre perd le focus.
- [ ] Polices sous Windows « un peu bancales »
  - Les polices de Typst sont déjà embarquées dans le binaire (feature `embedded-fonts` du world, active par défaut). Reste à décrire le problème exact sous Windows pour savoir quoi corriger.

## Tests et CI

- [x] Ajouter des tests unitaires JavaScript
- [x] Ajouter des tests d'intégration pour les commandes Tauri (tests Rust via `tauri::test` mock apps, sans tauri-driver)
- [x] Sortir les démos `dev/demo/` du périmètre (moyens de générer les GIFs du README, pas des tests)
- [x] Lancer `./manage.sh check` et `./manage.sh test` dans la CI (couvert par le workflow CI des PR)
- [x] Créer un workflow CI pour les PR (build + tests) en plus du workflow de release
- [x] Réparer le bundle AppImage
  - Corrigé en septembre 2026 : voir `docs/appimage.md` (WebKitGTK de l'hôte quand il existe, embarqué sinon, update info et `.zsync`, `manage.sh build appimage [--container]`).
- [x] Bundle Windows exécutable (et non setup NSIS)
- [x] Mettre à jour automatiquement les dépendances (Dependabot pour cargo, npm et les GitHub Actions, PR groupées sur `dev`)
- [x] Lancer les tests Rust sous Windows dans la CI (chemins, symlinks et renommages atomiques du world et du core)
- [x] Vérifier dans la CI la version minimale de Rust promise par `crates/world` (1.92)
- [x] Ajouter un linter au frontend (ESLint avec `no-undef` et `no-unused-vars`)
  - Fait en décembre 2026 : règles recommandées d'ESLint 10 (`frontend/eslint.config.mjs`), lancées par `./manage.sh check` et donc par la CI. Il a trouvé un vrai bug (`showToast` jamais importé dans le bloc-notes).
- [ ] Ajouter `// @ts-check` fichier par fichier dans le frontend (vérification des types par les commentaires JSDoc, sans passer à TypeScript)
- [ ] Ajouter un job macOS au build de release

## Fonctionnalités

- [x] Édition multi-fichiers : ouvrir les autres fichiers `.typ` du projet dans l'éditeur
  - Fait en v1.10.0 : sélecteur de fichiers (`Ctrl+P`), le preview compile toujours le fichier principal.
- [x] Complétion et snippets Typst dans Monaco
  - Fait en v1.11.0 : moteur de complétion de `typst-ide` (fonctions, paramètres, symboles, polices, chemins, paquets, labels) et documentation au survol.
- [x] Recherche dans tout le projet (`Ctrl+Shift+F`, avec remplacement)
- [x] Export des pages du preview en PNG/SVG (**File > Export pages as SVG/PNG**)
- [x] Fonctionnalité de commentaire (keytags `// COMMENT:` surlignés, carnet de commentaires, bouton d'ajout)
  - Implémentée en septembre 2026 : système modulaire de keytags (`frontend/src/js/comments/`) avec un registre configurable (mot-clé, label, couleur, activé) persisté en localStorage, détection dans les commentaires `//` et `/* */`, surlignage Monaco ligne entière, carnet de commentaires (recherche, filtres, clic vers le curseur) et fenêtre de gestion des keytags.
- [x] Preview dans une autre fenêtre (l'éditeur prend toute la place, et l'affichage redevient normal quand la fenêtre est fermée)
- [x] Exportation de configuration
- [x] Importation de configuration
- [x] Mode sombre
- [x] Options d'export PDF (PDF/A, PDF/UA-1, choix des pages)
- [ ] Mise à jour automatique (`tauri-plugin-updater`) et signature des builds
  - En partie fait : **Help > Check for updates** signale une nouvelle version et ouvre sa page, sans rien télécharger.
- [x] Ouvrir un fichier `.typ` passé en argument (double-clic dans le gestionnaire de fichiers, **Ouvrir avec**)
  - Fait en décembre 2026 : le dossier du fichier devient le projet et le fichier son fichier principal (`crates/app/src/launch.rs`). Dans le Flatpak, le portail ne partage que le fichier.
- [x] Aller à la définition (Ctrl+clic, `F12`) avec `typst_ide::definition`
  - Fait en décembre 2026 : `definition_at` dans `crates/core/src/compiler/ide.rs`, commande `definition`, fournisseur Monaco et ouverture de l'autre fichier par le workspace. Le peek (`Alt+F12`) est en lecture seule, l'autosave ne suivant que l'éditeur principal.
- [x] Formater le document avec typstyle (`Shift+Alt+F`, **Format Document** de Monaco)
  - Fait en décembre 2026 : `typstyle-core` 0.15.4 (Apache-2.0) dans `crates/core/src/format.rs`, commande `format_document`, fournisseur de formatage Monaco et entrée **Édition > Formater le document**. L'indentation est celle de l'éditeur, la largeur 80 colonnes.

## Flathub

- [x] Brand color : https://docs.flathub.org/docs/for-app-authors/metainfo-guidelines/quality-guidelines#brand-colors
  - Fait en v1.8.0 : `<branding>` ajouté dans `packaging/flatpak/io.github.gnoooo.typst-ide.metainfo.xml` avec `#8FE0EA` (clair) et `#1D7F8C` (sombre).
- [x] Ajouter les notes de version dans `<release>`
  - Fait en v1.8.0 : description de la release ajoutée dans le metainfo.
- [ ] Finaliser la page Flathub : https://flathub.org/fr/apps/io.github.gnoooo.typst-ide
  - [ ] Captures d'écran en anglais (les captures actuelles montrent les menus en français).
  - [ ] Icône 512 px avec marge et style contemporain.
  - [x] MIME `text/typst` : incohérent avec `text/x-typst`, et l'application ne traite pas les fichiers passés en argument. Retirer la ligne ou implémenter l'ouverture.
    - Fait en décembre 2026 : `MimeType=text/x-typst;` (le type de shared-mime-info) et `Exec=typst-ide %f`.

## Divers

- [ ] Retirer la migration `com.typst.ide` vers `io.github.gnoooo.typst-ide` une version après la v1.11.0 (code tagué `temp-migration-com.typst.ide`)
- [x] Assistant / solution pour l'AppImage (webkit bundlé cassé)
  - Résolu : voir `docs/appimage.md` (mode hybride WebKit hôte/embarqué, exclusions, conteneur de release).
- [x] Définir une procédure de suivi des versions de Typst (dépendance épinglée en 0.15 dans `core` et `world`, dépôt `typst-ide-world` à synchroniser)
  - Fait en décembre 2026 : **Typst updates** dans `docs/DEVELOPMENT.md` (version de patch, version mineure en 8 étapes, publication du World). `./manage.sh check` vérifie qu'une seule version de Typst est utilisée partout (`dev/scripts/typst_versions.py`), `./manage.sh info` montre la dernière sur crates.io.
- [x] Vérifier la surface de permissions Tauri (`opener:allow-open-url` accepte toute URL `https://**`)
  - Fait en décembre 2026 : la règle reste `https://**` (les dépôts des paquets sont sur n'importe quel domaine), mais seule la fenêtre principale peut ouvrir un lien (`capabilities/open-links.json`), avec le navigateur par défaut. Le réglage `requireLiteralLeadingDot`, qui ne s'appliquait qu'aux chemins, est retiré. Documenté dans **Security model** de `docs/ARCHITECTURE.md`, vérifié par un test qui passe par l'IPC réel.
- [ ] Découper les plus gros fichiers quand on y touche (`bibliography.rs`, `compile.rs`, `fs.rs`, `preview.js`)
