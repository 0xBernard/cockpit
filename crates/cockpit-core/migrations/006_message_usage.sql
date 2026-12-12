-- Session hydration looks up usage once per message.
CREATE INDEX usage_events_message ON usage_events(message_id, tool_invocation_id, role_kind);
