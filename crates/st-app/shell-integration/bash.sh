# smarterterm shell integration for bash.
#
# smarterterm starts bash with `--rcfile` pointing here, so nothing in your home directory is
# changed. It tells the terminal where each prompt starts, where a command's output starts,
# how the command ended, and which directory the shell is in (OSC 133 and OSC 7).
# To turn it off, set "shellIntegration": false in the profile.

# `--rcfile` replaces ~/.bashrc, so read that first: this shell should be the usual one.
if [ -r "$HOME/.bashrc" ]; then
    . "$HOME/.bashrc"
fi

# Only interactive shells have prompts, and only once per shell.
case "$-" in *i*) ;; *) return ;; esac
[ -z "${__st_integrated:-}" ] || return
__st_integrated=1
__st_ran=

__st_prompt() {
    local status=$?
    # Report the exit code only if a command ran since the last prompt: pressing Enter on an
    # empty line must not report the previous command again.
    if [ -n "$__st_ran" ]; then
        printf '\033]133;D;%s\007' "$status"
        __st_ran=
    fi
    # Working directory, percent-encoding what a URL cannot hold as it is. In the C locale a
    # string is bytes, which is what gets encoded: without it "ż" would come out as %17C.
    local LC_ALL=C
    local dir=$PWD encoded= char i
    for ((i = 0; i < ${#dir}; i++)); do
        char=${dir:i:1}
        case "$char" in
            [a-zA-Z0-9/._~-]) encoded+=$char ;;
            *) printf -v char '%%%02X' "'$char"; encoded+=$char ;;
        esac
    done
    printf '\033]7;file://%s%s\007' "${HOSTNAME:-localhost}" "$encoded"
    printf '\033]133;A\007'
    return "$status"
}

# Run before every prompt, ahead of whatever was already there.
if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
    PROMPT_COMMAND=(__st_prompt "${PROMPT_COMMAND[@]}")
else
    PROMPT_COMMAND="__st_prompt${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
fi

# End of the prompt, where typing starts. \[ \] keeps readline's idea of the line width right.
PS1="${PS1}\[\033]133;B\007\]"
# PS0 is shown after a command is read and before it runs. The array subscript is evaluated in
# this shell, which is how "a command ran" gets recorded without a DEBUG trap.
PS0='\033]133;C\007${__st_unused[$((__st_ran=1,0))]}'"${PS0:-}"
