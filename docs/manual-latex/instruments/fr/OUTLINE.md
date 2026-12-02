# Manuel « Instruments et synthétiseurs » — plan de la version française

## Périmètre

- Volume : `docs/manual-latex/instruments/`
- Langue cible : `fr/`, XeLaTeX + `polyglossia` (`\setmainlanguage{french}`)
- Source de la traduction initiale : branche `line/lang-src-fr`, pointe `bd1b677a0273`
- Autorité du contenu : chapitre chinois courant `zh/` ; l'anglais courant `en/` sert de contre-lecture
- Mise en page : `docs/manual-latex/common/yeban-manual.sty`
- Figures : uniquement `../figures/`, aucune nouvelle capture

## Chapitres

| Chapitre | Titre français | Contenu | État |
|---|---|---|---|
| 01 | Instruments et pistes | Trois chemins de signal, pistes et instruments, six préréglages d'usine, enregistrement/chargement, comparaison échantillonnage / synthèse / modélisation | Intégré, comparaison ajoutée |
| 02 | Bases du synthétiseur | Chaîne de signal, neuf paramètres projectables, valeurs des six préréglages, trois synthés repères, comparaison soustractif / FM / table d'ondes | Intégré, comparaison ajoutée |
| 03 | Voix de synthèse intégrées | Base commune, tableaux de paramètres, filiation DX7/Rhodes, six préréglages détaillés, limites de sauvegarde | Intégré, titres de préréglages corrigés |
| 04 | Échantillonnage et SFZ | Définition SFZ, trois entrées, zones / notes de base / vélocité, fichiers et repli, comparaison one-shot / multisample / multi-micro, bibliothèque, dépannage | Intégré, comparaison ajoutée |
| 05 | Instruments de modélisation physique | Synthèse modale, quatre modèles, paramètres partagés, excitation et voix, état du moteur, cas d'usage | Intégré |
| 06 | Boîte à rythmes | Deux routes de timbre, synthèse des timbres, programmation pas à pas, préréglages et résultat de génération, interface, limites | Intégré, section préréglages ajoutée |
| 07 | Instruments plugins | Périmètre, entrée et analyse, contrat de chargement, exécution à l'export, interface, frontière ARA, risques | Intégré |
| 08 | Exercices de conception sonore | Neuf paramètres et enveloppe fixe, méthode d'écriture, trois exercices (nappe, lead, basse), écoute des trois pistes | Intégré |
| 09 | Guide d'écoute des instruments iconiques | Quatre dimensions d'écoute, boîtes à rythmes et échantillonneurs, synthétiseurs, instruments électriques, six « pourquoi », table Yeban, exercices | Intégré |

## Contrôle de structure

- 9 chapitres, comme `zh/` et `en/`.
- Nombre de `\section` + `\subsection` par chapitre identique à `zh/` : 6 / 6 / 11 / 9 / 7 / 7 / 8 / 7 / 29.
- Les trois sections de comparaison décisionnelle et la section « Préréglages de batterie et résultat de la génération » manquantes dans la source `fr` ont été traduites depuis le chinois courant, avec l'anglais en contre-lecture.
- Les titres de préréglages `Hollow Lead`, `Warm Organ`, `Choir Pad`, `FM Bell`, `Glass Pluck`, `Sub Bass` restent les identifiants canoniques ; leurs anciens libellés français erronés ont été supprimés.
- Les citations classiques en tête de chapitre gardent le texte chinois original et ajoutent une traduction française.

## Fichiers localisés

- `fr/main.tex` : préambule `polyglossia` français
- `fr/OUTLINE.md` : ce plan
- `fr/TERMS.tsv` : terminologie française alignée sur `TERMS.tsv`
- `fr/HELP-MAP.tsv` : table des ancres d'aide avec libellés français

## Limites connues

- Quatre appels `\screenshot` hérités de la source pointent vers des captures absentes du dépôt commun (`sfz-load-report`, `device-rack-plugin-instrument`) ; ils sont conservés à l'identique, sans fabriquer de nouvelle image. Le build les signale comme placeholders.
- La traduction initiale de la branche source contient des formulations perfectibles ; cette intégration corrige les titres, les noms de préréglages et les sections manquantes, sans réécrire tout le corps de texte.
