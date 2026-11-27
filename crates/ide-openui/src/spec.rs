//! The component library: names, positional parameters and what each one is for. The same table
//! drives the system prompt that teaches a model the language, so the two cannot drift apart.

pub struct Component {
    pub name: &'static str,
    /// Positional parameters as they appear in a call; `?` marks optional ones.
    pub signature: &'static str,
    pub about: &'static str,
}

const fn c(name: &'static str, signature: &'static str, about: &'static str) -> Component {
    Component { name, signature, about }
}

pub const COMPONENTS: &[Component] = &[
    // Layout and content
    c("Stack", "Stack(children, direction?, gap?, align?)", "Lays out children in a column (direction \"column\", default) or a row (\"row\"). gap: \"none\" | \"s\" | \"m\" (default) | \"l\". align: \"start\" | \"center\" | \"end\" | \"stretch\" (default)."),
    c("Card", "Card(children, variant?)", "A bordered container. variant: \"default\" | \"sunk\" | \"clear\"."),
    c("CardHeader", "CardHeader(title, subtitle?)", "Title block, usually the first child of a Card."),
    c("TextContent", "TextContent(text, size?)", "Text with inline markdown (**bold**, *italic*, `code`, [links](url)). size: \"small\" | \"default\" | \"large\" | \"heading\"."),
    c("Callout", "Callout(variant, title, text?)", "A highlighted notice. variant: \"info\" | \"success\" | \"warning\" | \"error\"."),
    c("Separator", "Separator()", "A thin horizontal rule."),
    c("Tag", "Tag(text, variant?)", "A small label. variant: \"neutral\" | \"info\" | \"success\" | \"warning\" | \"danger\"."),
    c("TagBlock", "TagBlock(tags)", "A wrapping row of Tags; tags is an array of Tag or strings."),
    c("CodeBlock", "CodeBlock(language, code)", "A monospace code listing."),
    c("List", "List(items, ordered?)", "A bulleted or numbered list; items is an array of ListItem or strings; ordered is true or false."),
    c("ListItem", "ListItem(title, subtitle?)", "One entry of a List."),
    c("Link", "Link(label, url)", "A clickable web link."),
    c("Image", "Image(src, alt?)", "A picture. src is an http(s) address or a data: URI; it is downloaded and shown (PNG, JPEG, GIF, WebP, BMP, TIFF or SVG, up to 8 MB). Clicking opens the address."),
    c("Metric", "Metric(label, value, delta?)", "A key figure; delta such as \"+4.2%\" or \"-3\" is coloured green or red."),
    c("Progress", "Progress(value, label?)", "A progress bar; value is 0 to 100."),
    c("Steps", "Steps(items)", "A numbered vertical sequence; items is an array of StepsItem."),
    c("StepsItem", "StepsItem(title, details?)", "One step of Steps."),
    c("Carousel", "Carousel(children)", "A horizontally scrolling row of items."),
    c("Table", "Table(columns, rows)", "A table; columns is an array of Col, rows an array of arrays of cell values."),
    c("Col", "Col(label, align?)", "A Table column header. align: \"left\" (default) | \"right\" | \"center\"."),
    c("Tabs", "Tabs(items)", "Switchable panels; items is an array of TabItem."),
    c("TabItem", "TabItem(label, content)", "One tab; content is a component or an array of components."),
    c("Accordion", "Accordion(items)", "Collapsible sections; items is an array of AccordionItem."),
    c("AccordionItem", "AccordionItem(title, content)", "One section; content is a component or an array of components."),
    // Actions and forms
    c("Button", "Button(label, message?, variant?)", "A button. Clicking it sends `message` (default: the label) back to you as the user's next message. variant: \"primary\" (default) | \"secondary\"."),
    c("Buttons", "Buttons(buttons)", "A row of Button components."),
    c("Form", "Form(controls, submitLabel?, name?)", "A form; controls is an array of FormControl. Submitting sends the field values back to you as the user's next message."),
    c("FormControl", "FormControl(label, input, hint?)", "A labelled field; input is one of Input, TextArea, Select, CheckBox, RadioGroup, Switch, Slider."),
    c("Input", "Input(name, placeholder?, kind?)", "A one-line text field. kind: \"text\" (default) | \"number\" | \"email\" | \"password\"."),
    c("TextArea", "TextArea(name, placeholder?)", "A multi-word text field."),
    c("Select", "Select(name, options, placeholder?)", "Pick one of options (an array of strings)."),
    c("CheckBox", "CheckBox(name, label, checked?)", "A checkbox."),
    c("RadioGroup", "RadioGroup(name, options)", "Pick exactly one of options (an array of strings)."),
    c("Switch", "Switch(name, label, on?)", "An on/off switch."),
    c("Slider", "Slider(name, min, max, value?, step?)", "Choose a number between min and max."),
    // Charts
    c("BarChart", "BarChart(labels, series, title?)", "Grouped vertical bars; labels is an array of strings, series an array of Series."),
    c("LineChart", "LineChart(labels, series, title?)", "Lines over labelled points."),
    c("AreaChart", "AreaChart(labels, series, title?)", "Filled lines over labelled points."),
    c("Series", "Series(label, values)", "One data series: a name and an array of numbers (one per label)."),
    c("PieChart", "PieChart(slices, title?)", "A pie; slices is an array of Slice."),
    c("DonutChart", "DonutChart(slices, title?)", "A pie with a hole."),
    c("Slice", "Slice(label, value)", "One pie or donut slice."),
    c("RadarChart", "RadarChart(labels, series, title?)", "A radar (spider) chart with one axis per label."),
    c("ScatterChart", "ScatterChart(points, title?)", "Points on x and y axes; points is an array of Point."),
    c("Point", "Point(x, y, label?)", "One scatter point."),
];

/// The component named `name` (exact match).
pub fn lookup(name: &str) -> Option<&'static Component> {
    COMPONENTS.iter().find(|c| c.name == name)
}

/// Instructions that teach a model to answer with OpenUI Lang.
pub fn system_prompt() -> String {
    let mut p = String::from(
        "## Generative UI (OpenUI Lang)\n\
         When a visual answer is clearer than prose (comparisons, tables, metrics, charts, step lists, forms or choices), \
         put it in a fenced code block tagged `openui`. The block holds OpenUI Lang, which the editor renders as real \
         interface components. Keep ordinary explanations, code and edit proposals outside the block as usual.\n\n\
         Language rules:\n\
         - One statement per line: `name = Expression`. The entry point is the statement named `root`.\n\
         - Expressions are components `Name(arg1, arg2, ...)` with positional arguments (omit trailing optional ones), \
         arrays `[a, b]`, double-quoted strings, numbers, `true`, `false`, `null`, and names of other statements.\n\
         - Write `root` first and then the statements it uses; a name may be used before it is defined.\n\
         - Use only the components listed below. Do not invent components, attributes, HTML or CSS.\n\
         - Give every statement its own name (`header`, `salesTable`, ...) instead of deep nesting.\n\n\
         Components:\n",
    );
    for comp in COMPONENTS {
        p.push_str(&format!("- `{}`: {}\n", comp.signature, comp.about));
    }
    p.push_str(
        "\nExample:\n```openui\n\
         root = Card([header, stats, chart, actions])\n\
         header = CardHeader(\"Quarterly sales\", \"Q3 vs Q2\")\n\
         stats = Stack([users, revenue], \"row\")\n\
         users = Metric(\"Users\", \"12,400\", \"+4.2%\")\n\
         revenue = Metric(\"Revenue\", \"$88k\", \"-1.1%\")\n\
         chart = BarChart([\"Q2\", \"Q3\"], [Series(\"Sales\", [70, 88])], \"Revenue ($k)\")\n\
         actions = Buttons([Button(\"Show details\", \"Show the sales details\"), Button(\"Export\", \"Export this as CSV\", \"secondary\")])\n\
         ```\n\
         Buttons and forms send their message or field values back to you as the user's next message, so use them for \
         choices and follow-up actions.\n",
    );
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_signatures_start_with_the_name() {
        let mut seen = std::collections::HashSet::new();
        for comp in COMPONENTS {
            assert!(seen.insert(comp.name), "duplicate {}", comp.name);
            assert!(comp.signature.starts_with(&format!("{}(", comp.name)), "{}", comp.signature);
            assert!(comp.signature.ends_with(')'));
            assert!(!comp.about.is_empty());
        }
        assert!(lookup("Table").is_some() && lookup("Nope").is_none());
    }

    #[test]
    fn the_prompt_lists_every_component_and_its_example_parses() {
        let prompt = system_prompt();
        for comp in COMPONENTS {
            assert!(prompt.contains(comp.signature), "{} missing from the prompt", comp.name);
        }
        let block = prompt.split("```openui\n").nth(1).and_then(|s| s.split("```").next()).expect("example block");
        let parsed = crate::lang::parse(block);
        assert!(parsed.errors.is_empty() && !parsed.incomplete_tail, "{:?}", parsed.errors);
        let tree = crate::tree::build(&parsed);
        assert_eq!(tree.pending, 0);
        assert!(tree.unknown.is_empty(), "the example uses unknown components: {:?}", tree.unknown);
    }
}
