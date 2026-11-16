# Buggrapport: Skills-indexet injiceras inte i agentens system prompt

> **OBS: Denna fil ska INTE commitas. Radera den när en agent har läst den.**
> (Skriven av agenten på begäran av användaren, 2026-11-16.)

## Sammanfattning

Agenten i Basher svarade felaktigt att det inte går att skapa/spara egna skills.
Orsak: skills-indexet (eller i varje fall information om att skills är
användarskapbara TOML-filer) når inte agenten på ett tillförlitligt sätt.

## Vad som hände

1. Användaren frågade om agenten kan spara skills i Basher.
2. Agenten svarade **nej** – att skill-listan är fast och bara kan läsas via
   `load_skill`, inte skrivas.
3. Det var fel: skills är användarskapbara TOML-filer
   (`name`, `description`, `prompt`, `tools`) i datakatalogens `skills/`
   (`~/Library/Application Support/basher/skills/` på macOS,
   `~/.config/basher/skills/` på Linux), och agenten har `write_file` och kan
   alltså skapa nya.

## Analys

- README (avsnittet **Skills**) lovar att agenten ser "a compact index" av alla
  skills i katalogen och hämtar full recipe med `load_skill`.
- Agentens system prompt innehöll bara en minimal lista med tre fördefinierade
  namn (`commit`, `explain`, `summarize`) och inget om filformat, katalog eller
  att listan är användarutökbar.
- I detta fälle fanns inget index alls att se – agenten fick inte ens se
  mekanismen, och svarade därför "nej" med hög säkerhet istället för att
  undersöka (t.ex. läsa README:n eller kolla datakatalogen) innan.

## Förväntat beteende

- System prompten ska innehålla det kompakt index README:n beskriver, med en
  indikation på att skills är användarredigerbara (`skills/*.toml`), så att
  agenten minst svarar "kolla skills-katalogen" istället för ett bestämt nej.
- Alternativt: en kort notis i system prompten om att förmågor kan finnas
  utöver vad som listas, och att dokumentationen/datakatalogen ska konsulteras
  vid osäkerhet.

## Miljö

- Basher (utvecklingsrepo, macOS)
- Agentmodell: z-ai/glm-5.3-flash
