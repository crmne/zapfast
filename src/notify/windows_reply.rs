//! WinRT text input for message toasts. Fastframe handles registration.

use std::{path::Path, sync::OnceLock};

use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::{IPropertyValue, Metadata::ApiInformation, TypedEventHandler},
    UI::Notifications::{
        ToastActivatedEventArgs, ToastDismissalReason, ToastDismissedEventArgs, ToastNotification,
        ToastNotificationManager,
    },
    core::{HSTRING, IInspectable, Interface, Ref, Result},
};

use super::{NotificationSound, ReplyOffer, notification_app_id};

const ACTION: &str = "send-reply";
const INPUT: &str = "reply-text";
const GROUP: &str = "zapfast-reply";

pub(super) fn input_supported() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        ApiInformation::IsPropertyPresent(
            &HSTRING::from("Windows.UI.Notifications.ToastActivatedEventArgs"),
            &HSTRING::from("UserInput"),
        )
        .unwrap_or(false)
    })
}

pub(super) enum Response {
    Open,
    Reply(String),
    Dismissed,
    Failed,
}

pub(super) struct Toast {
    native: ToastNotification,
    activated: Option<i64>,
    dismissed: Option<i64>,
    failed: Option<i64>,
}

impl Toast {
    pub(super) fn close(&self) {
        let id = HSTRING::from(notification_app_id());
        if let Ok(notifier) = ToastNotificationManager::CreateToastNotifierWithId(&id) {
            let _ = notifier.Hide(&self.native);
        }
        if let (Ok(history), Ok(tag)) = (ToastNotificationManager::History(), self.native.Tag()) {
            let _ = history.RemoveGroupedTagWithId(&tag, &HSTRING::from(GROUP), &id);
        }
    }
}

impl Drop for Toast {
    fn drop(&mut self) {
        if let Some(token) = self.activated {
            let _ = self.native.RemoveActivated(token);
        }
        if let Some(token) = self.dismissed {
            let _ = self.native.RemoveDismissed(token);
        }
        if let Some(token) = self.failed {
            let _ = self.native.RemoveFailed(token);
        }
    }
}

pub(super) fn show(
    title: &str,
    body: &str,
    picture: Option<&Path>,
    sound: &NotificationSound,
    reply: &ReplyOffer,
    events: UnboundedSender<Response>,
) -> Result<Toast> {
    let document = document(title, body, picture, sound, reply)?;
    let mut toast = Toast {
        native: ToastNotification::CreateToastNotification(&document)?,
        activated: None,
        dismissed: None,
        failed: None,
    };
    toast
        .native
        .SetTag(&HSTRING::from(format!("{:016x}", rand::random::<u64>())))?;
    toast.native.SetGroup(&HSTRING::from(GROUP))?;

    let activation = events.clone();
    toast.activated = Some(toast.native.Activated(&TypedEventHandler::new(
        move |_, args: Ref<'_, IInspectable>| {
            if let Some(response) = activated(args.as_ref()) {
                let _ = activation.send(response);
            }
            Ok(())
        },
    ))?);
    let dismissal = events.clone();
    toast.dismissed = Some(toast.native.Dismissed(&TypedEventHandler::new(
        move |_, args: Ref<'_, ToastDismissedEventArgs>| {
            // An expired banner can still be used in notification history.
            if let Some(args) = args.as_ref()
                && args.Reason()? != ToastDismissalReason::TimedOut
            {
                let _ = dismissal.send(Response::Dismissed);
            }
            Ok(())
        },
    ))?);
    toast.failed = Some(toast.native.Failed(&TypedEventHandler::new(move |_, _| {
        let _ = events.send(Response::Failed);
        Ok(())
    }))?);
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(notification_app_id()))?
        .Show(&toast.native)?;
    Ok(toast)
}

fn activated(args: Option<&IInspectable>) -> Option<Response> {
    let args = args.and_then(|args| args.cast::<ToastActivatedEventArgs>().ok());
    let action = args.as_ref().and_then(|args| args.Arguments().ok());
    if action
        .as_ref()
        .is_none_or(|action| action.is_empty() || action == "open")
    {
        return Some(Response::Open);
    }
    if action? != ACTION {
        return None;
    }
    let input = args?.UserInput().ok()?.Lookup(&HSTRING::from(INPUT)).ok()?;
    let text = input
        .cast::<IPropertyValue>()
        .ok()?
        .GetString()
        .ok()?
        .to_string();
    (!text.trim().is_empty()).then_some(Response::Reply(text))
}

fn document(
    title: &str,
    body: &str,
    picture: Option<&Path>,
    sound: &NotificationSound,
    reply: &ReplyOffer,
) -> Result<XmlDocument> {
    let image = picture
        .and_then(|path| reqwest::Url::from_file_path(path).ok())
        .map(|url| {
            format!(
                r#"<image placement="appLogoOverride" hint-crop="circle" src="{}"/>"#,
                escape(url.as_str())
            )
        })
        .unwrap_or_default();
    let audio = if *sound == NotificationSound::System {
        ""
    } else {
        r#"<audio silent="true"/>"#
    };
    let xml = format!(
        r#"<toast launch="open">
          <visual><binding template="ToastGeneric">{image}<text>{}</text><text>{}</text></binding></visual>
          <actions>
            <input id="{INPUT}" type="text" placeHolderContent="{}"/>
            <action content="{}" arguments="{ACTION}" hint-inputId="{INPUT}" activationType="foreground"/>
          </actions>
          {audio}
        </toast>"#,
        escape(title),
        escape(body),
        escape(&reply.placeholder),
        escape(&reply.send),
    );
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(xml))?;
    Ok(document)
}

fn escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\t' | '\r' | '\n' => escaped.push(character),
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_notification_reply_has_a_bound_text_field_and_literal_preview() {
        let reply = ReplyOffer {
            session: 0,
            replies: Default::default(),
            placeholder: "Type a reply".into(),
            send: "Send".into(),
        };
        let document = document(
            "Ada & friends",
            "<actions>Hi 🙂</actions>",
            None,
            &NotificationSound::None,
            &reply,
        )
        .unwrap();
        let text = document
            .GetElementsByTagName(&HSTRING::from("text"))
            .unwrap();
        assert_eq!(text.Item(0).unwrap().InnerText().unwrap(), "Ada & friends");
        assert_eq!(
            text.Item(1).unwrap().InnerText().unwrap(),
            "<actions>Hi 🙂</actions>"
        );
        let xml = document.GetXml().unwrap().to_string();
        assert!(xml.contains(&format!(r#"id="{INPUT}" type="text""#)));
        assert!(xml.contains(&format!(r#"arguments="{ACTION}" hint-inputId="{INPUT}""#)));
    }
}
