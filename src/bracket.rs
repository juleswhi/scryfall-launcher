//! A deck's Commander bracket, estimated by Commander Spellbook
//! (commanderspellbook.com/find-my-combos) from its game changers, mass land
//! denial, extra turns and the combos in it.

use super::Result;
use reqwest::Client;
use serde::{Deserialize, Serialize};

const API: &str = "https://backend.commanderspellbook.com/estimate-bracket";
/// Where people can paste a list to see the estimate in full.
pub const SITE: &str = "https://commanderspellbook.com/find-my-combos/";

/// What Commander Spellbook made of a deck.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    pub tag: Tag,
    /// Why, most important first, e.g. "4 game changers: bracket 4+".
    pub reasons: Vec<String>,
    pub game_changers: Vec<String>,
    pub banned: Vec<String>,
}

/// Commander Spellbook's bracket tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tag {
    #[serde(rename = "E")]
    Exhibition,
    #[serde(rename = "C")]
    Core,
    #[serde(rename = "O")]
    Oddball,
    #[serde(rename = "P")]
    Powerful,
    #[serde(rename = "S")]
    Spicy,
    #[serde(rename = "R")]
    Ruthless,
    #[serde(rename = "B")]
    Banned,
}

impl Tag {
    /// The brackets it fits, e.g. "3+" or "3–4+"; None if it fits none.
    pub fn brackets(self) -> Option<&'static str> {
        Some(match self {
            Tag::Exhibition => "1+",
            Tag::Core => "2+",
            Tag::Oddball => "2–3+",
            Tag::Powerful => "3+",
            Tag::Spicy => "3–4+",
            Tag::Ruthless => "4+",
            Tag::Banned => return None,
        })
    }

    /// The lowest bracket it fits, for colouring: 1 to 4, or 5 if banned.
    pub fn level(self) -> u8 {
        match self {
            Tag::Exhibition => 1,
            Tag::Core => 2,
            Tag::Oddball | Tag::Powerful => 3,
            Tag::Spicy | Tag::Ruthless => 4,
            Tag::Banned => 5,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Tag::Exhibition => "Exhibition",
            Tag::Core => "Core",
            Tag::Oddball => "Oddball",
            Tag::Powerful => "Powerful",
            Tag::Spicy => "Spicy",
            Tag::Ruthless => "Ruthless",
            Tag::Banned => "Not legal",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Tag::Exhibition => "Fits any bracket",
            Tag::Core => "An unoptimized deck, bracket 2 or higher",
            Tag::Oddball => "Probably bracket 2 or 3, but hard to classify",
            Tag::Powerful => "A strong deck, bracket 3 or higher",
            Tag::Spicy => "Probably bracket 3 or 4, but hard to classify",
            Tag::Ruthless => "A competitive deck, bracket 4 or higher",
            Tag::Banned => "Has banned cards, so it fits no bracket",
        }
    }
}

/// A card and how many copies, as the estimate wants them.
pub struct Line<'a> {
    pub name: &'a str,
    pub quantity: u32,
}

/// Estimate the bracket of a deck with these commanders and other cards.
pub async fn estimate(
    client: &Client,
    commanders: &[Line<'_>],
    main: &[Line<'_>],
) -> Result<Estimate> {
    let result: Response = client
        .post(API)
        .json(&request(commanders, main))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(result.into_estimate())
}

#[derive(Serialize)]
struct Request<'a> {
    commanders: Vec<CardIn<'a>>,
    main: Vec<CardIn<'a>>,
}

#[derive(Serialize)]
struct CardIn<'a> {
    card: &'a str,
    quantity: u32,
}

fn request<'a>(commanders: &[Line<'a>], main: &[Line<'a>]) -> Request<'a> {
    let cards = |lines: &[Line<'a>]| {
        lines
            .iter()
            .map(|l| CardIn {
                card: l.name,
                quantity: l.quantity.max(1),
            })
            .collect()
    };
    Request {
        commanders: cards(commanders),
        main: cards(main),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    bracket_tag: Tag,
    #[serde(default)]
    cards: Vec<Classified>,
    #[serde(default)]
    combos: Vec<ClassifiedCombo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Classified {
    card: Named,
    #[serde(default)]
    quantity: u32,
    #[serde(default)]
    banned: bool,
    #[serde(default)]
    game_changer: bool,
    #[serde(default)]
    mass_land_denial: bool,
    #[serde(default)]
    extra_turn: bool,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClassifiedCombo {
    combo: ComboResults,
    #[serde(default)]
    relevant: bool,
    #[serde(default)]
    borderline_relevant: bool,
    #[serde(default)]
    arguably_two_card: bool,
    #[serde(default)]
    definitely_two_card: bool,
    /// 1 (slow) to 5 (fast), roughly.
    #[serde(default)]
    speed: u8,
    #[serde(default)]
    mass_land_denial: bool,
    #[serde(default)]
    extra_turn: bool,
    #[serde(default)]
    lock: bool,
    #[serde(default)]
    skip_turns: bool,
    #[serde(default)]
    control_all_opponents: bool,
    #[serde(default)]
    control_some_opponents: bool,
}

#[derive(Deserialize)]
struct ComboResults {
    #[serde(default)]
    produces: Vec<Produces>,
}

#[derive(Deserialize)]
struct Produces {
    feature: Named,
}

impl ClassifiedCombo {
    /// It wins the game (ending it in a draw doesn't count).
    fn wins(&self) -> bool {
        self.relevant
            && !self
                .combo
                .produces
                .iter()
                .any(|p| p.feature.name == "Draw the game")
    }
}

/// "1 combo" / "3 combos", and the like.
fn count(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

impl Response {
    /// The reasons follow Commander Spellbook's own explanation on its site.
    fn into_estimate(self) -> Estimate {
        let mut reasons = Vec::new();
        let copies = |f: fn(&Classified) -> bool| -> u32 {
            self.cards
                .iter()
                .filter(|c| f(c))
                .map(|c| c.quantity.max(1))
                .sum()
        };
        let names = |f: fn(&Classified) -> bool| -> Vec<String> {
            self.cards
                .iter()
                .filter(|c| f(c))
                .map(|c| c.card.name.clone())
                .collect()
        };
        let combos =
            |f: &dyn Fn(&ClassifiedCombo) -> bool| self.combos.iter().filter(|c| f(c)).count();

        let banned = copies(|c| c.banned);
        if banned > 0 {
            reasons.push(format!(
                "{}: no bracket",
                count(banned as usize, "banned card")
            ));
        }
        let game_changers = copies(|c| c.game_changer);
        match game_changers {
            0 => {}
            1..=3 => reasons.push(format!(
                "{}: bracket 3+",
                count(game_changers as usize, "game changer")
            )),
            _ => reasons.push(format!("{} game changers: bracket 4+", game_changers)),
        }
        let extra_turns = copies(|c| c.extra_turn);
        match extra_turns {
            0 => {}
            1 => reasons.push("1 extra turn card: bracket 2+".into()),
            n => reasons.push(format!("{n} extra turn cards: bracket 4+")),
        }
        let land_denial = copies(|c| c.mass_land_denial);
        if land_denial > 0 {
            reasons.push(format!(
                "{}: bracket 4+",
                count(land_denial as usize, "mass land denial card")
            ));
        }
        let mut combo_reason = |n: usize, what: &str, bracket: &str| {
            if n > 0 {
                reasons.push(format!("{} {what}: bracket {bracket}", count(n, "combo")));
            }
        };
        combo_reason(combos(&|c| c.extra_turn), "taking extra turns", "4+");
        combo_reason(combos(&|c| c.mass_land_denial), "denying lands", "4+");
        let control_all = combos(&|c| c.control_all_opponents);
        combo_reason(control_all, "controlling every opponent", "4+");
        if control_all == 0 {
            combo_reason(
                combos(&|c| c.control_some_opponents),
                "controlling an opponent",
                "3–4+",
            );
        }
        combo_reason(combos(&|c| c.lock), "locking opponents out", "3–4+");
        combo_reason(combos(&|c| c.skip_turns), "skipping turns", "3–4+");

        // Two-card combos, sorted into the first of these they fit, by
        // speed, whether they win, and whether they surely need just two cards.
        let mut fast_two = 0;
        let mut fast_few = 0;
        let mut fast_powerful = 0;
        let mut normal_win = 0;
        let mut normal_powerful = 0;
        let mut slow = 0;
        for c in self.combos.iter().filter(|c| c.arguably_two_card) {
            let two = c.definitely_two_card;
            if c.speed >= 4 && two && c.wins() {
                fast_two += 1;
            } else if c.speed >= 4 && c.relevant {
                fast_few += 1;
            } else if c.speed >= 4 && two && c.borderline_relevant {
                fast_powerful += 1;
            } else if c.speed >= 3 && two && c.relevant {
                normal_win += 1;
            } else if c.speed >= 3 && c.borderline_relevant {
                normal_powerful += 1;
            } else if c.speed >= 2 && two && c.relevant {
                slow += 1;
            }
        }
        let mut combo_reason = |n: usize, what: &str, bracket: &str| {
            if n > 0 {
                reasons.push(format!("{} {what}: bracket {bracket}", count(n, "combo")));
            }
        };
        combo_reason(fast_two, "winning fast with two cards", "4+");
        combo_reason(fast_few, "winning fast with few cards", "3–4+");
        combo_reason(fast_powerful, "of two cards, fast and powerful", "3–4+");
        combo_reason(normal_win, "winning with two cards", "3+");
        combo_reason(normal_powerful, "of two cards, powerful", "2–3+");
        combo_reason(slow, "winning late with two cards", "2+");

        Estimate {
            tag: self.bracket_tag,
            reasons,
            game_changers: names(|c| c.game_changer),
            banned: names(|c| c.banned),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_the_estimate() {
        let json = r#"{
            "bracketTag": "R",
            "cards": [
                {"card": {"name": "Thassa's Oracle"}, "quantity": 1, "banned": false,
                 "gameChanger": true, "massLandDenial": false, "extraTurn": false},
                {"card": {"name": "Demonic Consultation"}, "quantity": 1, "banned": false,
                 "gameChanger": true, "massLandDenial": false, "extraTurn": false},
                {"card": {"name": "Armageddon"}, "quantity": 1, "banned": false,
                 "gameChanger": false, "massLandDenial": true, "extraTurn": false},
                {"card": {"name": "Sol Ring"}, "quantity": 1, "banned": false,
                 "gameChanger": false, "massLandDenial": false, "extraTurn": false}
            ],
            "combos": [
                {"combo": {"produces": [{"feature": {"name": "Win the game"}}]},
                 "relevant": true, "borderlineRelevant": true, "arguablyTwoCard": true,
                 "definitelyTwoCard": true, "speed": 4, "massLandDenial": false,
                 "extraTurn": false, "lock": false, "skipTurns": false,
                 "controlAllOpponents": false, "controlSomeOpponents": false}
            ]
        }"#;
        let estimate = serde_json::from_str::<Response>(json)
            .unwrap()
            .into_estimate();
        assert_eq!(estimate.tag, Tag::Ruthless);
        assert_eq!(estimate.tag.brackets(), Some("4+"));
        assert_eq!(
            estimate.reasons,
            [
                "2 game changers: bracket 3+",
                "1 mass land denial card: bracket 4+",
                "1 combo winning fast with two cards: bracket 4+",
            ]
        );
        assert_eq!(
            estimate.game_changers,
            ["Thassa's Oracle", "Demonic Consultation"]
        );
    }

    #[test]
    fn sends_commanders_apart() {
        let commanders = [Line {
            name: "Tymna the Weaver",
            quantity: 1,
        }];
        let main = [Line {
            name: "Forest",
            quantity: 0,
        }];
        let json = serde_json::to_value(request(&commanders, &main)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "commanders": [{"card": "Tymna the Weaver", "quantity": 1}],
                "main": [{"card": "Forest", "quantity": 1}],
            })
        );
    }
}
