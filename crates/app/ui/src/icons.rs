use leptos::prelude::*;

/// One consistent custom 1.5px line icon set on a 24px grid with square joins and caps.
#[component]
pub fn Icon(#[prop(into)] name: String, #[prop(optional)] size: Option<u32>) -> impl IntoView {
    let px = size.unwrap_or(16);
    let name = name.to_string();
    let body = match name.as_str() {
        "plus" => view! { <path d="M12 5v14M5 12h14"/> }.into_any(),
        "close" => view! { <path d="M6 6l12 12M18 6L6 18"/> }.into_any(),
        "check" => view! { <path d="M5 12.5l4.5 4.5L19 7.5"/> }.into_any(),
        "arrow-up" => view! { <path d="M12 19V5M6.5 10.5L12 5l5.5 5.5"/> }.into_any(),
        "stop" => view! { <rect x="7" y="7" width="10" height="10"/> }.into_any(),
        "copy" => view! {
            <rect x="9" y="9" width="10" height="10"/>
            <path d="M5 15V5h10"/>
        }.into_any(),
        "trash" => view! {
            <path d="M4 7h16M9 7V4h6v3M6 7l1 12h10l1-12M10 11v5M14 11v5"/>
        }.into_any(),
        "search" => view! {
            <circle cx="10.5" cy="10.5" r="5.5"/>
            <path d="M15 15l5 5"/>
        }.into_any(),
        "hub" => view! {
            <path d="M12 3l8 4.5v9L12 21l-8-4.5v-9L12 3z"/>
            <path d="M12 3v18M4 7.5l8 4.5 8-4.5"/>
        }.into_any(),
        "import" => view! {
            <path d="M12 4v11M7.5 10.5L12 15l4.5-4.5M4 19h16"/>
        }.into_any(),
        "sliders" => view! {
            <path d="M5 4v6M5 14v6M12 4v10M12 18v2M19 4v2M19 10v10"/>
            <path d="M2.5 10h5M9.5 14h5M16.5 6h5"/>
        }.into_any(),
        "sun" => view! {
            <circle cx="12" cy="12" r="4"/>
            <path d="M12 2v2.5M12 19.5V22M2 12h2.5M19.5 12H22M4.9 4.9l1.8 1.8M17.3 17.3l1.8 1.8M19.1 4.9l-1.8 1.8M6.7 17.3l-1.8 1.8"/>
        }.into_any(),
        "moon" => view! { <path d="M20 14.5A8 8 0 019.5 4 8.2 8.2 0 1020 14.5z"/> }.into_any(),
        "monitor" => view! {
            <rect x="3" y="4" width="18" height="12"/>
            <path d="M8 20h8M12 16v4"/>
        }.into_any(),
        "chevron-down" => view! { <path d="M6 9l6 6 6-6"/> }.into_any(),
        "refresh" => view! {
            <path d="M20 12a8 8 0 11-2.3-5.6M20 4v5h-5"/>
        }.into_any(),
        "chip" => view! {
            <rect x="6" y="6" width="12" height="12"/>
            <rect x="9.5" y="9.5" width="5" height="5"/>
            <path d="M9 2.5V6M15 2.5V6M9 18v3.5M15 18v3.5M2.5 9H6M2.5 15H6M18 9h3.5M18 15h3.5"/>
        }.into_any(),
        "cloud" => view! {
            <path d="M7 18h10.5a4 4 0 00.6-7.95A6 6 0 006.6 8.6 4.7 4.7 0 007 18z"/>
        }.into_any(),
        "route" => view! {
            <circle cx="6" cy="18" r="2"/>
            <circle cx="18" cy="6" r="2"/>
            <path d="M8 18h5a3 3 0 000-6H9a3 3 0 010-6h7"/>
        }.into_any(),
        "terminal" => view! {
            <rect x="3" y="4" width="18" height="16"/>
            <path d="M7 9l3 3-3 3M12 15h5"/>
        }.into_any(),
        "warning" => view! {
            <path d="M12 3.5L21.5 20h-19L12 3.5z"/>
            <path d="M12 9.5v4.5M12 16.8v.4"/>
        }.into_any(),
        "arrow-left" => view! { <path d="M19 12H5M10.5 6.5L5 12l5.5 5.5"/> }.into_any(),
        "arrow-right" => view! { <path d="M5 12h14M13.5 6.5L19 12l-5.5 5.5"/> }.into_any(),
        "book" => view! {
            <path d="M4 5h6a3 3 0 013 3v11a2.5 2.5 0 00-2.5-2.5H4V5zM20 5h-6a3 3 0 00-3 3v11a2.5 2.5 0 012.5-2.5H20V5z"/>
        }.into_any(),
        "team" => view! {
            <circle cx="8" cy="8" r="2.8"/>
            <path d="M3 19a5 5 0 0110 0"/>
            <circle cx="17" cy="9" r="2.2"/>
            <path d="M15.5 14.2A4 4 0 0121 18"/>
        }.into_any(),
        "clock" => view! {
            <circle cx="12" cy="12" r="8.5"/>
            <path d="M12 7v5.5l3.5 2"/>
        }.into_any(),
        "keyboard" => view! {
            <rect x="2.5" y="6" width="19" height="12"/>
            <path d="M6 10h.01M9.5 10h.01M13 10h.01M16.5 10h.01M7 14h10"/>
        }.into_any(),
        "link" => view! {
            <path d="M10 14a4 4 0 005.7 0l3-3a4 4 0 00-5.7-5.7l-1.2 1.2M14 10a4 4 0 00-5.7 0l-3 3a4 4 0 005.7 5.7l1.2-1.2"/>
        }.into_any(),
        _ => view! { <circle cx="12" cy="12" r="7"/> }.into_any(),
    };
    view! {
        <svg
            class="icon"
            width=px.to_string()
            height=px.to_string()
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.5"
            stroke-linecap="square"
            stroke-linejoin="miter"
            aria-hidden="true"
            focusable="false"
        >
            {body}
        </svg>
    }
}

/// Brand mark: an N whose diagonal is the single signal accent.
#[component]
pub fn BrandMark(#[prop(optional)] size: Option<u32>) -> impl IntoView {
    let px = size.unwrap_or(26);
    view! {
        <svg class="brand-mark" width=px height=px viewBox="0 0 32 32" fill="none" aria-hidden="true">
            <rect x="1" y="1" width="30" height="30" stroke="currentColor" stroke-width="1.5"/>
            <path d="M9 24V8M23 24V8" stroke="currentColor" stroke-width="2.25" stroke-linecap="square"/>
            <path d="M9 8l14 16" stroke="var(--accent)" stroke-width="2.25" stroke-linecap="square"/>
        </svg>
    }
}
