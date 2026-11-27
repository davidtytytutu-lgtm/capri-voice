# CAPRI VOICE SERVER — Rust

API Rust (Axum) qui relie Capri Desktop à Fish Audio. La clé Fish Audio reste dans les variables d'environnement Render. La route `/speak` renvoie directement un MP3.

## Dépôt GitHub

Envoyer le contenu de ce dossier à la racine du dépôt `davidtytytutu-lgtm/capri-voice`. Conserver impérativement `src/main.rs` dans le dossier `src`.

## Déploiement Render

Créer un Web Service depuis le dépôt.

- Runtime : Rust
- Build command : `cargo build --release`
- Start command : `./target/release/capri-voice-server`
- Health check path : `/health`

Le fichier `render.yaml` contient également cette configuration.

## Variables Render obligatoires

Dans Render > service > Environment, ajouter :

- `FISH_API_KEY` : ta clé API Fish Audio.
- `CAPRI_SERVER_TOKEN` : un secret long et aléatoire.

Variables facultatives :

- `FISH_REFERENCE_ID` : identifiant de ta voix Fish Audio.
- `MAX_TEXT_LENGTH` : longueur maximale du texte (5000 par défaut).
- `SPEAKS_PER_MINUTE` : nombre de requêtes par IP et par minute (10 par défaut).

Ne mets jamais les vraies clés dans GitHub. `.env.example` est uniquement un modèle.

## Routes

| Méthode | Route | Authentification | Résultat |
|---|---|---|---|
| GET | `/` | Non | Message serveur |
| GET | `/health` | Non | État du serveur |
| GET | `/voices` | Oui | Configuration voix |
| POST | `/speak` | Oui | Audio MP3 |

Pour les routes protégées, envoyer le header `x-capri-token` contenant exactement la valeur de `CAPRI_SERVER_TOKEN`.

### Exemple POST /speak

Header :
```http
Content-Type: application/json
x-capri-token: TON_SECRET
```

Corps :
```json
{
  "text": "Bonjour David, je suis Capri."
}
```

La réponse est un flux audio MP3.

## Modèle Fish Audio

Le serveur utilise explicitement `s2.1-pro-free` dans le header `model`. Il ne bascule pas automatiquement vers un modèle payant. Si Fish Audio renvoie HTTP 402, vérifie que le modèle gratuit est toujours disponible pour ta clé.

## Test

Une fois déployé, ouvre :
`https://TON-SERVICE.onrender.com/health`

Le résultat doit afficher `"status":"online"`.

Tu peux ensuite tester `/speak` avec Postman ou un autre client HTTP en envoyant le header et le JSON ci-dessus, puis en enregistrant la réponse dans `capri-test.mp3`.
