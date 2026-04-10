/// Parse [POINT:x,y:label:screenN] tags from Claude's streaming responses.
///
/// Rust equivalent of CompanionManager.parsePointingCoordinates()
/// (CompanionManager.swift:784-823).
///
/// The regex and parse logic are ported line-for-line from the Swift original.
use crate::state::PointingParseResult;
use once_cell::sync::Lazy;
use regex::Regex;

/// The regex pattern for matching [POINT:...] tags at the end of a response.
///
/// Matches:
///   [POINT:none]
///   [POINT:123,456:label]
///   [POINT:123,456:label:screen2]
///
/// Capture groups (1-based):
///   1: X coordinate (digits)
///   2: Y coordinate (digits)
///   3: Label (optional, non-colon/non-bracket characters)
///   4: Screen number (optional, digits after ":screen")
///
/// From CompanionManager.swift:786.
static POINT_TAG_REGEX: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"\[POINT:(?:none|(\d+)\s*,\s*(\d+)(?::([^\]:\s][^\]:]*?))?(?::screen(\d+))?)\]\s*$",
    )
    .expect("POINT tag regex is invalid")
});

/// Parse a [POINT:...] tag from the end of Claude's response text.
///
/// Returns a PointingParseResult with:
/// - spoken_text: the response with the tag stripped
/// - coordinate: (x, y) in screenshot pixel space, or None if [POINT:none] or no tag
/// - element_label: short description like "search bar"
/// - screen_number: 1-based screen number, or None to use cursor's screen
pub fn parse_pointing_coordinates(response_text: &str) -> PointingParseResult {
    let Some(regex_match) = POINT_TAG_REGEX.find(response_text) else {
        // No [POINT:...] tag found at all
        return PointingParseResult {
            spoken_text: response_text.to_string(),
            coordinate: None,
            element_label: None,
            screen_number: None,
        };
    };

    // Strip the tag from the spoken text
    let spoken_text = response_text[..regex_match.start()]
        .trim_end()
        .to_string();

    // Check if this is [POINT:none]
    let Some(captures) = POINT_TAG_REGEX.captures(response_text) else {
        return PointingParseResult {
            spoken_text,
            coordinate: None,
            element_label: Some("none".to_string()),
            screen_number: None,
        };
    };

    // Try to extract X and Y coordinates
    let x_coordinate = captures
        .get(1)
        .and_then(|matched| matched.as_str().parse::<f64>().ok());
    let y_coordinate = captures
        .get(2)
        .and_then(|matched| matched.as_str().parse::<f64>().ok());

    let coordinate = match (x_coordinate, y_coordinate) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => None,
    };

    // Extract the optional label
    let element_label = captures
        .get(3)
        .map(|matched| matched.as_str().trim().to_string())
        .or_else(|| {
            if coordinate.is_none() {
                Some("none".to_string())
            } else {
                None
            }
        });

    // Extract the optional screen number
    let screen_number = captures
        .get(4)
        .and_then(|matched| matched.as_str().parse::<u32>().ok());

    PointingParseResult {
        spoken_text,
        coordinate,
        element_label,
        screen_number,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_point_with_coordinates_and_label() {
        let result = parse_pointing_coordinates(
            "click the save button [POINT:1100,42:save button]",
        );
        assert_eq!(result.spoken_text, "click the save button");
        assert_eq!(result.coordinate, Some((1100.0, 42.0)));
        assert_eq!(result.element_label.as_deref(), Some("save button"));
        assert_eq!(result.screen_number, None);
    }

    #[test]
    fn test_parse_point_none() {
        let result =
            parse_pointing_coordinates("html is a markup language [POINT:none]");
        assert_eq!(result.spoken_text, "html is a markup language");
        assert_eq!(result.coordinate, None);
    }

    #[test]
    fn test_parse_point_with_screen_number() {
        let result = parse_pointing_coordinates(
            "that terminal is on your other monitor [POINT:400,300:terminal:screen2]",
        );
        assert_eq!(result.spoken_text, "that terminal is on your other monitor");
        assert_eq!(result.coordinate, Some((400.0, 300.0)));
        assert_eq!(result.element_label.as_deref(), Some("terminal"));
        assert_eq!(result.screen_number, Some(2));
    }

    #[test]
    fn test_no_point_tag() {
        let result = parse_pointing_coordinates("just a normal response");
        assert_eq!(result.spoken_text, "just a normal response");
        assert_eq!(result.coordinate, None);
        assert_eq!(result.element_label, None);
        assert_eq!(result.screen_number, None);
    }

    #[test]
    fn test_coordinates_with_spaces() {
        let result = parse_pointing_coordinates("text [POINT:100 , 200:button]");
        assert_eq!(result.coordinate, Some((100.0, 200.0)));
    }
}
