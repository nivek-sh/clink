# clink

> Notificaciones interactivas siempre visibles para cuando tu agente de IA te necesita.

**clink** es un servidor [MCP](https://modelcontextprotocol.io) acompañado de una pequeña aplicación de escritorio. Cuando un agente de IA (Claude Code, T3 Code, o cualquier cliente compatible con MCP) necesita input del usuario, clink muestra una ventana flotante *por encima de todo* —incluso sobre juegos o videos en pantalla completa— para que puedas responder sin cambiar de contexto.

Nació pensado para [T3 Code](https://github.com/pingdotgg/t3code), pero cualquier modelo o cliente MCP puede usarlo.

## El problema

Dejas a una IA trabajando y te pones a jugar, ver un video o simplemente te distraes. La IA se detiene a preguntarte algo… y se queda esperando minutos (u horas) sin que te enteres. Una notificación sonora es fácil de ignorar o de perder; cambiar de ventana para responder interrumpe lo que estabas haciendo.

## La idea

- **Preguntas al instante:** cuando el agente necesita una decisión, aparece una tarjeta en una esquina de la pantalla con:
  - una pregunta con respuesta libre (input de texto),
  - opciones a elegir (ej. `A`, `B`, `C`), y/o
  - ambas: opciones más una respuesta personalizada.
- **No se cierra sola:** la tarjeta permanece visible hasta que:
  1. respondes vía texto,
  2. seleccionas una opción, o
  3. presionas **Ver**, que te lleva a la aplicación de origen (terminal, T3 Code, etc.) para responder *in situ*; en ese caso clink se cierra y la pregunta queda en la app original como siempre.
- **Aviso de término:** el agente también puede notificar cuando terminó su trabajo.
- **Todo lo dispara la IA** a través de las herramientas del MCP.

## Configuración humana (no modificable por la IA)

La configuración de clink pertenece al usuario y **no se expone vía MCP**:

- Posición de la notificación: arriba-derecha, arriba-izquierda, abajo-derecha o abajo-izquierda.
- Activar/desactivar las notificaciones, aunque el MCP siga activo (en ese caso el agente cae al flujo normal de su aplicación).

## Estado

🚧 En diseño temprano. Aún no hay código funcional.

## Licencia

[MIT](LICENSE)
