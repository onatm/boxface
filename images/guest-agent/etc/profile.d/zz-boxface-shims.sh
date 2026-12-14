# The guest agent's shims come first on a login shell's PATH, as on every program the guest
# agent starts, so a command credentials are delivered for gets them. Sorted after the other
# profile.d scripts, which put their own directories first.
case ":$PATH:" in
  *:/run/boxface-guest/bin:*) ;;
  *) PATH="/run/boxface-guest/bin:$PATH" ;;
esac
export PATH
